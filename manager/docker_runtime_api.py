# Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
"""Docker backend of the repository runtime controller.

The Kubernetes `RuntimeController` drives this class through the same five calls it uses on the Kubernetes API
(`get`, `list`, `create`, `replace`, `delete`) and the same rendered objects (`kubernetes_resources.render`), so the
lifecycle, the runtime contract and the status codes are one code path on both targets. This module only translates:

* Deployment -> one container per pod container (init containers run to completion first), `shareProcessNamespace`
  -> `PidMode container:<first>`, Recreate on `replace`; the Deployment name and `<name>.<namespace>.svc` are network
  aliases of the first container, so the Service DNS names of the manifests resolve on the Docker network;
* PersistentVolumeClaim -> named volume `<namespace>_<claim>`, `subPath` -> volume subpath (Docker >= 26), `fsGroup`
  -> ownership set once when the volume is created;
* Secret / ConfigMap -> files under `<state>/secrets/<name>/<key>` and `<state>/configmaps/<name>/<key>` of the state
  volume (the router mounts the registry and keys subpaths read only); `secretKeyRef` env -> the file's value;
* Job -> the same containers, restarted only after a failure, at most `backoffLimit` times; affinity has no
  meaning on one machine;
* Service -> stored object; StorageClass -> reclaim `Delete`; PersistentVolume -> absent.

Requests go to the Docker Engine API through a socket proxy (`DOCKER_HOST=tcp://...`) that allows containers and
volumes only. Every object carries the controller's labels; nothing without them is ever changed.
"""
import base64
import copy
import json
import os
from pathlib import Path
import re
import secrets
import time
from urllib.error import HTTPError, URLError
from urllib.parse import quote, urlencode, urlsplit
from urllib.request import ProxyHandler, Request, build_opener

from .kubernetes_api import KubernetesError

API = "/v1.45"  # volume subpath (Docker Engine 26)
STATE_KINDS = {"Deployment": "deployments", "Job": "jobs", "Service": "services", "Secret": "secrets", "ConfigMap": "configmaps"}
NAME = re.compile(r"[a-z0-9][a-z0-9.-]{0,251}[a-z0-9]|[a-z0-9]")


class DockerEngine:
    """Minimal Docker Engine API client over HTTP (the socket proxy), standard library only."""

    def __init__(self, host=None):
        host = host or os.environ.get("DOCKER_HOST", "")
        parsed = urlsplit(host)
        if parsed.scheme != "tcp" or not parsed.hostname:
            raise ValueError("DOCKER_HOST_INVALID")
        self.base = f"http://{parsed.hostname}:{parsed.port or 2375}{API}"
        self.opener = build_opener(ProxyHandler({}))

    def request(self, method, path, body=None, query=None, timeout=30):
        url = self.base + path + ("?" + urlencode(query) if query else "")
        request = Request(url, data=json.dumps(body).encode() if body is not None else None,
                          headers={"Content-Type": "application/json"}, method=method)
        try:
            with self.opener.open(request, timeout=timeout) as response:
                raw = response.read(8_388_608)
                return json.loads(raw) if raw.strip() else None
        except HTTPError as error:
            status = error.code
            error.close()
            if status == 404 and method in ("GET", "DELETE"):
                return None
            if status == 304:
                return None
            raise KubernetesError("DOCKER_ACCESS_DENIED" if status in (401, 403) else
                                  "K8S_RESOURCE_CONFLICT" if status == 409 else "DOCKER_API_UNAVAILABLE", status) from None
        except (OSError, URLError, ValueError):
            raise KubernetesError("DOCKER_API_UNAVAILABLE") from None


def _bytes(memory):
    match = re.fullmatch(r"([1-9][0-9]{0,6})(Mi|Gi)", memory)
    if not match:
        raise KubernetesError("RUNTIME_RESOURCES_INVALID")
    return int(match.group(1)) * (1 << (20 if match.group(2) == "Mi" else 30))


def _cpus(value):
    return float(value[:-1]) / 1000 if value.endswith("m") else float(value)


class DockerAPI:
    """Kubernetes-API-shaped facade over Docker for `RuntimeController` (same calls, same objects)."""

    def __init__(self, namespace, network, state_root, state_volume, engine=None, helper_image=None, owner_uid=10001):
        if not NAME.fullmatch(namespace) or not network or not state_volume:
            raise ValueError("DOCKER_CONFIG_INVALID")
        self.namespace, self.network, self.state_volume = namespace, network, state_volume
        self.state = Path(state_root)
        self.engine = engine or DockerEngine()
        self.helper_image, self.owner_uid = helper_image, owner_uid

    # -- naming ---------------------------------------------------------------------------------------------
    def volume(self, claim):
        return f"{self.namespace}_{claim}"

    def container(self, deployment, name):
        return f"{self.namespace}-{deployment}-{name}"

    def _file(self, kind, name):
        if not NAME.fullmatch(name):
            raise KubernetesError("K8S_RESOURCE_CONFLICT")
        return self.state / "objects" / STATE_KINDS[kind] / (name + ".json")

    # -- stored objects (Deployment/Service/Secret/ConfigMap) -----------------------------------------------
    def _load(self, kind, name):
        path = self._file(kind, name)
        if not path.is_file():
            return None
        body = json.loads(path.read_text())
        if kind in ("Secret", "ConfigMap"):
            folder = self.state / STATE_KINDS[kind] / name
            data = {}
            for item in sorted(folder.iterdir()) if folder.is_dir() else []:
                raw = item.read_bytes()
                data[item.name] = base64.b64encode(raw).decode() if kind == "Secret" else raw.decode()
            body["data"] = data
        return body

    def _store(self, body):
        kind, name = body["kind"], body["metadata"]["name"]
        stored = copy.deepcopy(body)
        stored["metadata"].setdefault("uid", secrets.token_hex(16))
        stored["metadata"]["resourceVersion"] = str(int(stored["metadata"].get("resourceVersion", "0")) + 1)
        stored["metadata"].setdefault("generation", 1)
        data = stored.pop("data", None)
        if kind in ("Secret", "ConfigMap"):
            folder = self.state / STATE_KINDS[kind] / name
            folder.mkdir(parents=True, exist_ok=True)
            wanted = {}
            for key, value in (data or {}).items():
                if not re.fullmatch(r"[A-Za-z0-9._-]{1,253}", key):
                    raise KubernetesError("K8S_RESOURCE_CONFLICT")
                wanted[key] = base64.b64decode(value) if kind == "Secret" else value.encode()
            for key, raw in wanted.items():
                temporary = folder / f".{key}.{secrets.token_hex(4)}"
                temporary.write_bytes(raw)
                temporary.chmod(0o440 if kind == "Secret" else 0o444)
                os.replace(temporary, folder / key)  # atomic for readers (router reload)
            for item in folder.iterdir():
                if item.name not in wanted and not item.name.startswith("."):
                    item.unlink()
        path = self._file(kind, name)
        path.parent.mkdir(parents=True, exist_ok=True)
        temporary = path.with_suffix(".tmp")
        temporary.write_text(json.dumps(stored, sort_keys=True))
        os.replace(temporary, path)
        return self._load(kind, name) if kind in ("Secret", "ConfigMap") else stored

    def _forget(self, kind, name):
        self._file(kind, name).unlink(missing_ok=True)
        folder = self.state / STATE_KINDS.get(kind, "") / name
        if kind in ("Secret", "ConfigMap") and folder.is_dir():
            for item in folder.iterdir():
                item.unlink()
            folder.rmdir()

    # -- Kubernetes API surface -----------------------------------------------------------------------------
    def get(self, kind, name):
        if kind == "StorageClass":
            return dict(kind=kind, metadata=dict(name=name), reclaimPolicy="Delete")
        if kind == "PersistentVolume":
            return None
        if kind == "PersistentVolumeClaim":
            volume = self.engine.request("GET", f"/volumes/{quote(self.volume(name), safe='')}")
            if volume is None:
                return None
            labels = volume.get("Labels") or {}
            return dict(kind=kind, metadata=dict(name=name, labels=labels, uid=labels.get("codegraph.io/uid", name)),
                        spec={}, status=dict(phase="Bound"))
        body = self._load(kind, name)
        if body is not None and kind == "Deployment":
            body["status"] = self._deployment_status(body)
        if body is not None and kind == "Job":
            body["status"] = self._job_status(body)
        return body

    def list(self, kind, selector=None):
        if kind == "PersistentVolumeClaim":
            volumes = (self.engine.request("GET", "/volumes", query={"filters": json.dumps(
                {"label": ["codegraph.io/installation=" + self.namespace]})}) or {}).get("Volumes") or []
            prefix = self.namespace + "_"
            return [self.get(kind, v["Name"][len(prefix):]) for v in volumes if v["Name"].startswith(prefix)]
        folder = self.state / "objects" / STATE_KINDS.get(kind, "-")
        names = sorted(p.stem for p in folder.glob("*.json")) if folder.is_dir() else []
        return [self.get(kind, name) for name in names]

    def create(self, body):
        kind, name = body["kind"], body["metadata"]["name"]
        if kind == "PersistentVolumeClaim":
            if self.get(kind, name) is not None:
                raise KubernetesError("K8S_RESOURCE_CONFLICT", 409)
            labels = dict(body["metadata"].get("labels", {}), **{"codegraph.io/uid": secrets.token_hex(16)})
            self.engine.request("POST", "/volumes/create", dict(Name=self.volume(name), Labels=labels))
            self._own(self.volume(name))
            return self.get(kind, name)
        if kind not in STATE_KINDS:
            raise KubernetesError("K8S_ACCESS_DENIED", 403)
        if self._file(kind, name).is_file():
            raise KubernetesError("K8S_RESOURCE_CONFLICT", 409)
        stored = self._store(body)
        if kind in ("Deployment", "Job"):
            self._launch(stored)
            stored["status"] = self._deployment_status(stored) if kind == "Deployment" else self._job_status(stored)
        return stored

    def replace(self, body):
        kind, name = body["kind"], body["metadata"]["name"]
        current = self._load(kind, name)
        if current is None:
            raise KubernetesError("K8S_API_UNAVAILABLE", 404)
        if body["metadata"].get("resourceVersion") not in (None, current["metadata"].get("resourceVersion")):
            raise KubernetesError("K8S_RESOURCE_CONFLICT", 409)
        body = copy.deepcopy(body)
        body.pop("status", None)
        body["metadata"]["uid"] = current["metadata"]["uid"]
        if kind == "Deployment":
            self._remove_containers(name)  # strategy Recreate
        stored = self._store(body)
        if kind == "Deployment":
            self._launch(stored)
            stored["status"] = self._deployment_status(stored)
        return stored

    def delete(self, resource):
        kind, name = resource["kind"], resource["metadata"]["name"]
        if kind == "PersistentVolumeClaim":
            self.engine.request("DELETE", f"/volumes/{quote(self.volume(name), safe='')}")
            return None
        current = self._load(kind, name)
        if current is None:
            return None
        if resource["metadata"].get("uid") not in (None, current["metadata"].get("uid")):
            raise KubernetesError("K8S_RESOURCE_CONFLICT", 409)
        if kind in ("Deployment", "Job"):
            self._remove_containers(name)
        self._forget(kind, name)
        return None

    # -- Deployment translation -----------------------------------------------------------------------------
    def _containers(self, deployment):
        found = self.engine.request("GET", "/containers/json", query={"all": "1", "filters": json.dumps(
            {"label": [f"codegraph.io/installation={self.namespace}", f"codegraph.io/deployment={deployment}"]})}) or []
        return sorted(found, key=lambda c: c.get("Labels", {}).get("codegraph.io/order", "9"))

    def _remove_containers(self, deployment):
        for item in reversed(self._containers(deployment)):  # dependent (shared PID) containers first
            self.engine.request("POST", f"/containers/{item['Id']}/stop", query={"t": "30"}, timeout=60)
            self.engine.request("DELETE", f"/containers/{item['Id']}", query={"force": "1"})

    def _deployment_status(self, body):
        pod = body["spec"]["template"]["spec"]
        expected = len(pod["containers"])
        ready = 0
        for item in self._containers(body["metadata"]["name"]):
            if item.get("Labels", {}).get("codegraph.io/init") == "true":
                continue
            inspect = self.engine.request("GET", f"/containers/{item['Id']}/json") or {}
            state = inspect.get("State") or {}
            health = (state.get("Health") or {}).get("Status")
            if state.get("Running") and health in (None, "healthy"):
                ready += 1
        generation = body["metadata"].get("generation", 1)
        return dict(observedGeneration=generation, replicas=1, updatedReplicas=1, readyReplicas=1 if ready == expected else 0)

    def _job_status(self, body):
        """Complete when every container ended well, Failed when Docker stopped restarting one that did not."""
        containers = [self.engine.request("GET", f"/containers/{item['Id']}/json") or {}
                      for item in self._containers(body["metadata"]["name"]) if item.get("Labels", {}).get("codegraph.io/init") != "true"]
        states = [item.get("State") or {} for item in containers]
        if any(state.get("Running") or state.get("Restarting") or state.get("Status") == "created" for state in states):
            return dict(active=1)
        failed = not states or any(state.get("ExitCode") != 0 for state in states)
        ends = sorted(state.get("FinishedAt", "") for state in states)
        # Docker writes nanoseconds, Kubernetes seconds
        when = re.sub(r"\.\d+", "", ends[-1]) if ends and ends[-1] else None
        return dict(conditions=[dict(type="Failed" if failed else "Complete", status="True", lastTransitionTime=when)])

    def _secret_value(self, reference):
        path = self.state / "secrets" / reference["name"] / reference["key"]
        if not path.is_file():
            raise KubernetesError("K8S_RUNTIME_NOT_READY")
        return path.read_text().strip()

    def _mounts(self, container, volumes):
        mounts = []
        by_name = {volume["name"]: volume for volume in volumes}
        for mount in container.get("volumeMounts", []):
            volume = by_name[mount["name"]]
            spec = dict(Type="volume", Target=mount["mountPath"], ReadOnly=bool(mount.get("readOnly")))
            if "persistentVolumeClaim" in volume:
                spec["Source"] = self.volume(volume["persistentVolumeClaim"]["claimName"])
                subpath = mount.get("subPath")
            elif "secret" in volume or "configMap" in volume:
                spec["Source"] = self.state_volume
                folder = "secrets/" + volume["secret"]["secretName"] if "secret" in volume else "configmaps/" + volume["configMap"]["name"]
                subpath = folder + ("/" + mount["subPath"] if mount.get("subPath") else "")
                spec["ReadOnly"] = True
            else:
                raise KubernetesError("K8S_RESOURCE_CONFLICT")
            if subpath:
                spec["VolumeOptions"] = dict(Subpath=subpath)
            mounts.append(spec)
        return mounts

    def _create_container(self, body, container, order, pod, primary, init=False):
        deployment = body["metadata"]["name"]
        name = self.container(deployment, container["name"])
        env = []
        for item in container.get("env", []):
            value = item.get("value")
            if value is None:
                value = self._secret_value(item["valueFrom"]["secretKeyRef"])
            env.append(f"{item['name']}={value}")
        context = dict(pod.get("securityContext", {}), **container.get("securityContext", {}))
        labels = dict(body["metadata"].get("labels", {}), **body["metadata"].get("annotations", {}), **{
            "codegraph.io/installation": self.namespace, "codegraph.io/deployment": deployment,
            "codegraph.io/container": container["name"], "codegraph.io/order": str(order),
            "codegraph.io/init": "true" if init else "false"})
        host = dict(Mounts=self._mounts(container, pod.get("volumes", [])), NetworkMode=self.network,
                    RestartPolicy=dict(Name="no") if init else dict(Name="unless-stopped") if body["kind"] != "Job" else
                    dict(Name="on-failure", MaximumRetryCount=body["spec"].get("backoffLimit", 6)))
        limits = container.get("resources", {}).get("limits", {})
        if limits.get("cpu"):
            host["NanoCpus"] = int(_cpus(limits["cpu"]) * 1_000_000_000)
        if limits.get("memory"):
            host["Memory"] = _bytes(limits["memory"])
        if context.get("allowPrivilegeEscalation") is False:
            host["SecurityOpt"] = ["no-new-privileges"]
        if primary and pod.get("shareProcessNamespace"):
            host["PidMode"] = "container:" + primary
        create = dict(Image=container["image"], Env=env, Labels=labels, HostConfig=host)
        if context.get("runAsUser") is not None:
            create["User"] = f"{context['runAsUser']}:{context.get('runAsGroup', context['runAsUser'])}"
        if container.get("command"):
            create["Entrypoint"] = container["command"][:1]
            create["Cmd"] = container["command"][1:]
        probe = container.get("readinessProbe") or container.get("livenessProbe")
        if probe and probe.get("httpGet"):
            startup = container.get("startupProbe") or {}
            create["Healthcheck"] = dict(
                Test=["CMD", "curl", "-fsS", f"http://127.0.0.1:{probe['httpGet']['port']}{probe['httpGet']['path']}"],
                Interval=probe.get("periodSeconds", 10) * 1_000_000_000,
                Timeout=probe.get("timeoutSeconds", 3) * 1_000_000_000,
                Retries=probe.get("failureThreshold", 3),
                StartPeriod=startup.get("periodSeconds", 0) * startup.get("failureThreshold", 0) * 1_000_000_000)
        if not init and order == 0 and body["kind"] != "Job":
            # Service DNS of the manifests (`<name>` and `<name>.<namespace>.svc`) on the Docker network
            create["NetworkingConfig"] = dict(EndpointsConfig={self.network: dict(
                Aliases=[deployment, f"{deployment}.{self.namespace}.svc"])})
        created = self.engine.request("POST", "/containers/create", create, query={"name": name})
        self.engine.request("POST", f"/containers/{created['Id']}/start")
        return created["Id"], name

    def _launch(self, body):
        pod = body["spec"]["template"]["spec"]
        for number, container in enumerate(pod.get("initContainers", [])):
            identifier, _ = self._create_container(body, container, 100 + number, pod, None, init=True)
            result = self.engine.request("POST", f"/containers/{identifier}/wait", timeout=600) or {}
            self.engine.request("DELETE", f"/containers/{identifier}", query={"force": "1"})
            if result.get("StatusCode") != 0:
                raise KubernetesError("K8S_RUNTIME_NOT_READY")
        primary = None
        for order, container in enumerate(pod["containers"]):
            _, name = self._create_container(body, container, order, pod, primary)
            primary = primary or name

    def _own(self, volume):
        """`fsGroup`: a new volume belongs to the runtime user, set once by a short-lived root helper."""
        if not self.helper_image:
            return
        created = self.engine.request("POST", "/containers/create", dict(
            Image=self.helper_image, User="0:0", Entrypoint=["sh"],
            Cmd=["-c", f"chown {self.owner_uid}:{self.owner_uid} /volume && chmod 0770 /volume"],
            Labels={"codegraph.io/installation": self.namespace, "codegraph.io/init": "true"},
            HostConfig=dict(Mounts=[dict(Type="volume", Source=volume, Target="/volume")], NetworkMode="none")),
            query={"name": f"{self.namespace}-own-{secrets.token_hex(4)}"})
        self.engine.request("POST", f"/containers/{created['Id']}/start")
        result = self.engine.request("POST", f"/containers/{created['Id']}/wait", timeout=120) or {}
        self.engine.request("DELETE", f"/containers/{created['Id']}", query={"force": "1"})
        if result.get("StatusCode") != 0:
            raise KubernetesError("K8S_STORAGE_NOT_READY")

    def bootstrap(self, registry, keys):
        """The router mounts these two subpaths: they must exist before it starts."""
        for kind, name in (("ConfigMap", registry), ("Secret", keys)):
            if self._load(kind, name) is None:
                data = {"registry.json": json.dumps(dict(schemaVersion=1, repositories=[]))} if kind == "ConfigMap" else {}
                self._store(dict(apiVersion="v1", kind=kind, metadata=dict(name=name, labels={
                    "codegraph.io/managed-by": "runtime-controller", "codegraph.io/installation": self.namespace}),
                    data=data))
            (self.state / STATE_KINDS[kind] / name).mkdir(parents=True, exist_ok=True)

    def seed_secret(self, name, key, path, labels):
        """Operator-provided Secret of the manifests (e.g. the embedding key) from a Compose secret file."""
        value = Path(path).read_bytes().strip()
        body = dict(apiVersion="v1", kind="Secret", metadata=dict(name=name, labels=labels),
                    data={key: base64.b64encode(value).decode()})
        current = self._load("Secret", name)
        if current is None:
            self._store(body)
        elif current.get("data") != body["data"]:
            body["metadata"]["resourceVersion"] = current["metadata"]["resourceVersion"]
            body["metadata"]["uid"] = current["metadata"]["uid"]
            self._store(body)
