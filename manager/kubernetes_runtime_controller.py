# Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
"""automatic private Kubernetes runtime reconciler.

No destructive operations or application-schema changes. All progress is
recoverable from queued jobs, settings and deterministically named resources.

runtime Deployments converge to the rendered spec (hash annotation) and
the controller waits for PostgreSQL/migrations at startup with backoff.
repository metadata (from the `repositories` table) is copied into the
runtime registry and re-aligned on every cycle, also for active runtimes.
the builder of a repository is a Job, created when an indexing is admitted; a light Job removes the
generations it replaced.
"""
import base64
import copy
from datetime import datetime, timedelta, timezone
import hashlib
import json
import os
from pathlib import Path
import secrets
import signal
import time
from urllib.parse import urlsplit, urlunsplit

from sqlalchemy import inspect, select, text
from sqlalchemy.exc import SQLAlchemyError
from sqlalchemy.orm import Session

from .database import get_engine
from .kubernetes_api import KubernetesAPI, KubernetesError
from .codegraph_control import BUILDER_LOCK
from .kubernetes_resources import JOB_LABEL, builder_job, builder_mode, render
from .models import ApplicationSetting, Base, IndexJob, Repository, RepositoryRuntime, utc_now
from .provision_repository_runtime import provision
from .repository_runtime import repository_id, repository_mode
from .runtime_requests import pending_runtime_requests
from .runtime_provisioning_status import CODES, status_key
from .runtime_decommission import deleted_runtime_requests, require_drained, purge_uuid_root, purge_repository_records

MANAGED = "codegraph.io/managed-by"
OWNER = "runtime-controller"
INSTALLATION = "codegraph.io/installation"
REPOSITORY = "codegraph.io/repository-id"
REGISTRY = "codegraph-runtime-registry"
KEYS = "codegraph-runtime-keys"
SPEC_HASH = "codegraph.io/rendered-spec-sha256"
READY_PATH = Path("/tmp/runtime-controller-ready")
INDEXING = ("RUNNING", "RECONCILING")  # admitted: a builder is needed
# a builder that failed for good is tried again after this long, while its indexing is still admitted
BUILDER_RETRY = timedelta(seconds=30)
# a replaced generation is kept ten minutes; a success older than a day has been collected
COLLECT_AFTER, COLLECT_WITHIN = timedelta(minutes=11), timedelta(days=1)


def log(event, **fields):
    """Structured, secret-free controller log line."""
    print(json.dumps(dict(event=event, **fields), sort_keys=True), flush=True)


def public_repository_url(value):
    """repository URL without credentials (userinfo, query, fragment); None if not http(s)."""
    if not isinstance(value, str) or len(value) > 2048 or any(ord(c) < 33 or ord(c) == 127 for c in value):
        return None
    try:
        parsed = urlsplit(value)
        port = parsed.port
    except ValueError:
        return None
    if parsed.scheme.lower() not in {"http", "https"} or not parsed.hostname:
        return None
    host = parsed.hostname if ":" not in parsed.hostname else "[" + parsed.hostname + "]"
    return urlunsplit((parsed.scheme.lower(), host + (f":{port}" if port else ""), parsed.path, "", ""))


def repository_metadata(repository):
    """descriptive registry metadata; the `repositories` table is the source of truth."""
    values = dict(projectName=repository.project_name, displayName=repository.display_name,
                  provider=repository.provider, repositoryUrl=public_repository_url(repository.repository_url),
                  targetBranch=repository.target_branch)
    return {key: value for key, value in values.items() if isinstance(value, str) and value}


def spec_digest(body):
    return hashlib.sha256(json.dumps(body["spec"], sort_keys=True, separators=(",", ":")).encode()).hexdigest()


def validate_config(config):
    from re import fullmatch
    for field in ("namespace", "storageClass", "projectsPvc", "signalsPvc", "telemetryPvc", "routerKeySecret"):
        if not isinstance(config.get(field), str) or not fullmatch(r"[a-z0-9][a-z0-9.-]{0,251}[a-z0-9]|[a-z0-9]", config[field]):
            raise ValueError("K8S_CONFIG_INVALID")
    if not config.get("image") or not isinstance(config["image"], str):
        raise ValueError("K8S_CONFIG_INVALID")
    maximum = config.get("maxRuntimes")
    if type(maximum) is not int or not 1 <= maximum <= 100:
        raise ValueError("K8S_CONFIG_INVALID")
    # Reuse the offline renderer's conservative capacity and topology contract.
    entries = [dict(repositoryId=f"00000000-0000-4000-8000-{n:012d}", keySecret="test")
               for n in range(1, maximum + 1)]
    render(dict(config, repositories=entries))
    return config


class RuntimeController:
    def __init__(self, engine, api, config, probe):
        self.engine, self.api = engine, api
        self.config = validate_config(config)
        self.on_demand = builder_mode(self.config) == "job"
        self.probe = probe
        self.labels = {MANAGED: OWNER, INSTALLATION: self.config["namespace"]}
        self.projects = Path(os.getenv("PROJECTS_ROOT", "/projects"))
        self.signals = Path(os.getenv("SIGNAL_DIR", "/signals"))
        self.telemetry = Path(os.getenv("CODEGRAPH_TELEMETRY_DIR", "/telemetry"))

    def owned(self, resource, value=None):
        labels = resource.get("metadata", {}).get("labels", {})
        expected = dict(self.labels, **({REPOSITORY: value} if value else {}))
        if any(labels.get(key) != val for key, val in expected.items()):
            raise KubernetesError("K8S_RESOURCE_CONFLICT")

    def ensure(self, body, value=None):
        body = copy.deepcopy(body)
        labels = dict(self.labels, **({REPOSITORY: value} if value else {}))
        body["metadata"]["labels"] = dict(body["metadata"].get("labels", {}), **labels)
        digest = None
        if body["kind"] == "Deployment":
            # the rendered spec is the desired state of an owned Deployment.
            digest = spec_digest(body)
            body["metadata"]["annotations"] = dict(body["metadata"].get("annotations", {}), **{SPEC_HASH: digest})
        existing = self.api.get(body["kind"], body["metadata"]["name"])
        if existing is None:
            try:
                return self.api.create(body)
            except KubernetesError as error:
                if error.status != 409:
                    raise
                existing = self.api.get(body["kind"], body["metadata"]["name"])
                if existing is None:
                    raise
        self.owned(existing, value)
        if digest and existing["metadata"].get("annotations", {}).get(SPEC_HASH) != digest:
            updated = copy.deepcopy(existing)
            updated.pop("status", None)
            updated["spec"] = body["spec"]
            updated["metadata"]["labels"] = dict(existing["metadata"].get("labels", {}), **body["metadata"]["labels"])
            updated["metadata"]["annotations"] = dict(existing["metadata"].get("annotations", {}), **{SPEC_HASH: digest})
            # resourceVersion from GET fences concurrent edits; a conflict is retried next cycle.
            existing = self.api.replace(updated)
            log("runtime_deployment_updated", repositoryId=value, name=body["metadata"]["name"], specSha256=digest)
        return existing

    def shared(self, kind, name, data):
        return self.ensure(dict(apiVersion="v1", kind=kind,
                                metadata=dict(name=name, namespace=self.config["namespace"]), data=data))

    def save_data(self, resource, data):
        if resource.get("data", {}) != data:
            updated = copy.deepcopy(resource)
            updated["data"] = data
            # resourceVersion from GET fences concurrent edits; conflict retries.
            self.api.replace(updated)

    def eligible(self, value):
        with Session(self.engine) as db:
            repository = db.get(Repository, value)
            runtime = db.get(RepositoryRuntime, value)
            if repository is None or repository.deleted_at is not None or (runtime and runtime.state == "tombstoned"):
                raise KubernetesError("REPOSITORY_NOT_FOUND")
            if not repository.enabled:
                raise KubernetesError("REPOSITORY_DISABLED")

    def capacity(self, value):
        storage = self.api.get("StorageClass", self.config["storageClass"])
        if not storage or storage.get("reclaimPolicy", "Delete") != "Delete":
            raise KubernetesError("K8S_VOLUME_RECLAIM_INVALID")
        deployments = self.api.list("Deployment")
        runtime_names = {item["metadata"]["name"] for item in deployments
                         if item["metadata"]["name"].startswith("codegraph-repo-")}
        # Partial creations also consume a slot, including after a controller crash.
        runtime_names.update(item["metadata"]["name"] for item in self.api.list("PersistentVolumeClaim")
                             if item["metadata"]["name"].startswith("codegraph-repo-"))
        if "codegraph-repo-" + value not in runtime_names and len(runtime_names) >= self.config["maxRuntimes"]:
            raise KubernetesError("RUNTIME_CAPACITY_INSUFFICIENT")
        for field in ("projectsPvc", "signalsPvc", "telemetryPvc"):
            claim = self.api.get("PersistentVolumeClaim", self.config[field])
            if not claim or claim.get("status", {}).get("phase") != "Bound":
                raise KubernetesError("K8S_STORAGE_NOT_READY")
        if self.config.get("model", "jina-code-v2") != "graph-only" and "embeddingService" not in self.config:
            claim = self.api.get("PersistentVolumeClaim", self.config["modelCachePvc"])
            warm = self.api.get("Job", "codegraph-model-prewarm")
            if (not claim or claim.get("status", {}).get("phase") != "Bound" or not warm or
                    not any(c.get("type") == "Complete" and c.get("status") == "True"
                            for c in warm.get("status", {}).get("conditions", []))):
                raise KubernetesError("MODEL_CACHE_NOT_READY")

    @staticmethod
    def registry_document(registry):
        try:
            current = json.loads(registry["data"]["registry.json"])
            ids = [repository_id(item["repositoryId"]) for item in current["repositories"]]
            if current.get("schemaVersion") != 1 or len(ids) != len(set(ids)):
                raise ValueError()
        except (KeyError, TypeError, ValueError):
            raise KubernetesError("K8S_RESOURCE_CONFLICT") from None
        return current

    def publish(self, entry, key):
        keys = self.shared("Secret", KEYS, {})
        data = dict(keys.get("data", {}))
        data[entry["repositoryId"] + ".api-key"] = key
        self.save_data(keys, data)
        registry = self.shared("ConfigMap", REGISTRY, {"registry.json": json.dumps(dict(schemaVersion=1, repositories=[]))})
        current = self.registry_document(registry)
        entries = [item for item in current["repositories"] if item["repositoryId"] != entry["repositoryId"]]
        entries.append(entry)
        current["repositories"] = sorted(entries, key=lambda item: item["repositoryId"])
        self.save_data(registry, {"registry.json": json.dumps(current, sort_keys=True)})

    def reconcile(self, value):
        value = repository_id(value)
        self.eligible(value)
        self.capacity(value)
        with Session(self.engine) as db:
            provision(db, value, self.projects, self.signals, self.telemetry)
        name = "codegraph-repo-" + value
        key_name = name + "-key"
        # Persist once in Kubernetes; no key in DB, argv, logs or exception text.
        secret = self.ensure(dict(apiVersion="v1", kind="Secret", type="Opaque",
                                 metadata=dict(name=key_name, namespace=self.config["namespace"]),
                                 data={"api-key": base64.b64encode(secrets.token_hex(32).encode()).decode()}), value)
        encoded = secret.get("data", {}).get("api-key", "")
        try:
            key = base64.b64decode(encoded, validate=True).decode("ascii")
            if not key or len(key) > 4096 or any(ord(c) < 33 or ord(c) > 126 for c in key):
                raise ValueError()
        except (ValueError, UnicodeError):
            raise KubernetesError("K8S_RESOURCE_CONFLICT") from None
        if self.config.get("memoryServiceUrl"):
            # the space token (HMAC of the memory service key), never the key itself
            from .memory_api import service_key, space_token
            memory_key = service_key()
            if memory_key is None:
                raise KubernetesError("MEMORY_SERVICE_DISABLED")
            self.ensure(dict(apiVersion="v1", kind="Secret", type="Opaque",
                             metadata=dict(name=name + "-memory", namespace=self.config["namespace"]),
                             data={"token": base64.b64encode(space_token(memory_key, value).encode()).decode()}), value)
        for body in self.runtime_objects(value):
            self.ensure(body, value)
        deployment = self.api.get("Deployment", name)
        if (deployment.get("status", {}).get("observedGeneration", 0) < deployment["metadata"].get("generation", 1)
                or deployment.get("status", {}).get("readyReplicas", 0) != 1):
            raise KubernetesError("K8S_RUNTIME_NOT_READY")
        endpoint = f"http://{name}.{self.config['namespace']}.svc:8080/mcp"
        if not self.probe(endpoint, key, value):
            raise KubernetesError("K8S_RUNTIME_NOT_READY")
        self.eligible(value)
        with Session(self.engine) as db:
            metadata = repository_metadata(db.get(Repository, value))
        entry = dict(repositoryId=value, state="active", workspaceRoot="/projects/" + value,
                     endpoint=endpoint, keyFile="/registry/keys/" + value + ".api-key", metadata=metadata)
        self.publish(entry, encoded)
        router_key = Path(os.environ.get("CODEGRAPH_MCP_API_KEY_FILE", "/run/mcp-secrets/mcp_api_key")).read_text().strip()
        if not self.probe(os.getenv("CODEGRAPH_MCP_URL", "http://codegraph:8080/mcp"), router_key, value, router=True):
            raise KubernetesError("K8S_ROUTING_NOT_READY")
        with Session(self.engine) as db:
            # Locks/refresh prevent delete/disable racing the final DB activation.
            provision(db, value, self.projects, self.signals, self.telemetry, activate=True)

    def runtime_objects(self, value, kinds=("PersistentVolumeClaim", "Deployment", "Service")):
        name = "codegraph-repo-" + value
        manifest, _ = render(dict(self.config, repositories=[dict(repositoryId=value, keySecret=name + "-key")]))
        return [body for body in manifest["items"] if body["metadata"]["name"] == name and body["kind"] in kinds]

    def converge(self, value):
        """an active runtime receives the current rendered Deployment/Service
        (e.g. new runtimeResources or image) without manual deletion. Never creates
        keys or volumes: a missing key Secret is a conflict, not a reason to rotate."""
        key = self.api.get("Secret", "codegraph-repo-" + value + "-key")
        if key is None:
            raise KubernetesError("K8S_RESOURCE_CONFLICT")
        self.owned(key, value)
        for body in self.runtime_objects(value, kinds=("Deployment", "Service")):
            applied = self.ensure(body, value)
            if body["kind"] == "Deployment":
                self.announce_builder_mode(value, applied)

    @staticmethod
    def settled(deployment):
        """The one Pod of the current spec is ready and no Pod of a previous one is left."""
        status = deployment.get("status", {})
        return (status.get("observedGeneration", 0) >= deployment["metadata"].get("generation", 1)
                and all(status.get(key, 0) == 1 for key in ("replicas", "updatedReplicas", "readyReplicas")))

    def announce_builder_mode(self, value, deployment):
        """the lock file says that the builder is a Job. It appears only when no container of the previous
        kind is left, since that one does not hold the lock, and disappears before one can come back."""
        path = self.signals / value / BUILDER_LOCK
        if not self.on_demand:
            path.unlink(missing_ok=True)
        elif not path.exists() and path.parent.is_dir() and self.settled(deployment):
            os.close(os.open(path, os.O_CREAT | os.O_RDWR | os.O_NOFOLLOW, 0o600))
            log("runtime_builder_on_demand", repositoryId=value)

    def jobs(self):
        """The Jobs of this controller, by repository and run."""
        found = {}
        for item in self.api.list("Job", f"{MANAGED}={OWNER},{INSTALLATION}={self.config['namespace']}"):
            labels = item.get("metadata", {}).get("labels", {})
            if all(labels.get(key) == value for key, value in self.labels.items()) and labels.get(JOB_LABEL) and labels.get(REPOSITORY):
                # (a list answer has no kind in its items)
                found.setdefault((labels[REPOSITORY], labels[JOB_LABEL]), []).append(dict(item, kind="Job"))
        return found

    @staticmethod
    def finished(job):
        """When a Job ended, None while it has not."""
        for condition in job.get("status", {}).get("conditions", []):
            if condition.get("type") in ("Complete", "Failed") and condition.get("status") == "True":
                when = condition.get("lastTransitionTime")
                return datetime.fromisoformat(when.replace("Z", "+00:00")) if when else datetime.min.replace(tzinfo=timezone.utc)
        return None

    def sync_builders(self, now=None):
        """a builder for each admitted indexing of a runtime without one that is still at work."""
        if not self.on_demand:
            return
        now = now or utc_now()
        with Session(self.engine) as db:
            values = db.scalars(select(Repository.id).join(RepositoryRuntime, RepositoryRuntime.repository_id == Repository.id)
                                .where(RepositoryRuntime.state == "active", Repository.deleted_at.is_(None)).order_by(Repository.id)).all()
            admitted = {row.repository_id: (row.id, row.attempt) for row in db.scalars(
                select(IndexJob).where(IndexJob.repository_id.in_(values), IndexJob.status.in_(INDEXING)))}
            succeeded = {}
            for row in db.scalars(select(IndexJob).where(IndexJob.repository_id.in_(values), IndexJob.status == "SUCCESS",
                                  IndexJob.completed_at.is_not(None)).order_by(IndexJob.completed_at)):
                succeeded[row.repository_id] = (row.id, row.completed_at if row.completed_at.tzinfo else row.completed_at.replace(tzinfo=timezone.utc))
        jobs = self.jobs()
        for value in values:
            if not (self.signals / value / BUILDER_LOCK).exists():
                continue  # its Pod still has the builder of before
            try:
                self.sync_builder(value, admitted.get(value), succeeded.get(value), jobs, now)
            except KubernetesError as error:
                log("runtime_builder_failed", repositoryId=value, reasonCode=error.code)

    def sync_builder(self, value, admitted, succeeded, jobs, now):
        builds = jobs.get((value, "build"), [])
        collects = jobs.get((value, "collect"), [])
        ended = {item["metadata"]["name"]: self.finished(item) for item in builds}
        if admitted:
            if any(when is None for when in ended.values()):
                return
            identifier, attempt = admitted
            name = f"codegraph-build-{value[:8]}-{identifier[:8]}-{attempt}"
            if name in ended and now - ended[name] < BUILDER_RETRY:
                return
            for item in builds:  # the last one is kept for its log until another is needed
                self.api.delete(item)
            if name not in ended:  # (a Job of this name goes away first)
                self.launch(value, name, "build")
            return
        if any(when is None for when in ended.values()):
            return
        for item in sorted(builds, key=lambda item: ended[item["metadata"]["name"]])[:-1]:
            self.api.delete(item)
        if succeeded and COLLECT_AFTER <= now - succeeded[1] <= COLLECT_WITHIN:
            name = f"codegraph-collect-{value[:8]}-{succeeded[0][:8]}"
            if name not in {item["metadata"]["name"] for item in collects}:
                for item in collects:
                    self.api.delete(item)
                self.launch(value, name, "collect")

    def launch(self, value, name, run):
        self.ensure(builder_job(self.config, value, "codegraph-repo-" + value + "-key", name, run), value)
        log("runtime_job_created", repositoryId=value, name=name, run=run)

    def refresh_metadata(self, desired):
        """one registry write per cycle, only when DB metadata differ from the entries."""
        registry = self.api.get("ConfigMap", REGISTRY)
        if not registry:
            return []
        self.owned(registry)
        current = self.registry_document(registry)
        changed = []
        for item in current["repositories"]:
            metadata = desired.get(item["repositoryId"])
            if metadata is not None and item.get("metadata") != metadata:
                item["metadata"] = metadata
                changed.append(item["repositoryId"])
        if changed:
            self.save_data(registry, {"registry.json": json.dumps(current, sort_keys=True)})
            log("runtime_registry_metadata_updated", repositoryIds=changed)
        return changed

    def sync_active(self):
        with Session(self.engine) as db:
            rows = db.scalars(select(Repository).join(RepositoryRuntime, RepositoryRuntime.repository_id == Repository.id)
                              .where(RepositoryRuntime.state == "active", Repository.deleted_at.is_(None))
                              .order_by(Repository.id)).all()
            desired = {row.id: repository_metadata(row) for row in rows}
            enabled = [row.id for row in rows if row.enabled]
        for value in enabled:
            if getattr(self, "health_path", None):
                self.health_path.write_text(str(time.time()))
            try:
                self.converge(value)
            except KubernetesError as error:
                log("runtime_sync_failed", repositoryId=value, reasonCode=error.code)
            except (OSError, ValueError) as error:
                log("runtime_sync_failed", repositoryId=value,
                    reasonCode=str(error) if str(error) in CODES else "K8S_PROVISION_FAILED")
        try:
            self.refresh_metadata(desired)
        except KubernetesError as error:
            log("runtime_registry_metadata_failed", reasonCode=error.code)

    def status(self, value, code, attempt, now):
        code = code if code in CODES else "K8S_PROVISION_FAILED"
        delay = (5 if code in {"K8S_RUNTIME_NOT_READY", "K8S_ROUTING_NOT_READY", "RUNTIME_DRAIN_PENDING"} else
                 (30, 120, 600)[min(max(attempt - 1, 0), 2)])
        terminal = code in {"RUNTIME_ACTIVE", "RUNTIME_DECOMMISSIONED"}
        data = dict(stage="decommissioned" if code == "RUNTIME_DECOMMISSIONED" else
                    "active" if code == "RUNTIME_ACTIVE" else "pending", reasonCode=code,
                    attempt=attempt, retryAt=None if terminal else (now + timedelta(seconds=delay)).isoformat())
        with Session(self.engine) as db:
            row = db.get(ApplicationSetting, status_key(value))
            if row is None:
                db.add(ApplicationSetting(key=status_key(value), value=data))
            else:
                if row.value.get("volume"):
                    data["volume"] = row.value["volume"]
                row.value = data
                row.version += 1
            db.commit()
        print(json.dumps(dict(event="runtime_provisioning", repositoryId=value, **data)), flush=True)

    def decommission(self, value):
        value = repository_id(value)
        with Session(self.engine) as db:
            require_drained(db, value)
        registry = self.api.get("ConfigMap", REGISTRY)
        if registry:
            self.owned(registry)
            current = json.loads(registry["data"]["registry.json"])
            current["repositories"] = [item for item in current["repositories"] if item["repositoryId"] != value]
            self.save_data(registry, {"registry.json": json.dumps(current, sort_keys=True)})
            router_key = Path(os.environ.get("CODEGRAPH_MCP_API_KEY_FILE", "/run/mcp-secrets/mcp_api_key")).read_text().strip()
            if not self.probe(os.getenv("CODEGRAPH_MCP_URL", "http://codegraph:8080/mcp"),
                              router_key, value, router=True, removed=True):
                raise KubernetesError("K8S_ROUTING_NOT_READY")
        name = "codegraph-repo-" + value
        # Foreground deletion only disappears once dependents (ReplicaSets/Pods)
        # have gone. Never delete mounted storage while a writer still exists.
        deployment = self.api.get("Deployment", name)
        if deployment:
            self.owned(deployment, value)
            self.api.delete(deployment)
            raise KubernetesError("RUNTIME_DRAIN_PENDING")
        jobs = [item for (owner, _), items in self.jobs().items() if owner == value for item in items]
        if jobs:
            for item in jobs:
                self.api.delete(item)
            raise KubernetesError("RUNTIME_DRAIN_PENDING")
        for kind, resource_name in (("Service", name), ("Secret", name + "-key"), ("Secret", name + "-memory"), ("PersistentVolumeClaim", name)):
            resource = self.api.get(kind, resource_name)
            if resource:
                self.owned(resource, value)
                if kind == "PersistentVolumeClaim" and resource.get("spec", {}).get("volumeName"):
                    volume = dict(name=resource["spec"]["volumeName"], claimUid=resource["metadata"]["uid"])
                    persistent = self.api.get("PersistentVolume", volume["name"])
                    self.validate_volume(persistent, name, volume)
                    with Session(self.engine) as db:
                        row = db.get(ApplicationSetting, status_key(value))
                        if row:
                            row.value = {**row.value, "volume": volume}
                        else:
                            db.add(ApplicationSetting(key=status_key(value), value={"volume": volume}))
                        db.commit()
                self.api.delete(resource)
                if self.api.get(kind, resource_name):
                    raise KubernetesError("RUNTIME_DRAIN_PENDING")
        with Session(self.engine) as db:
            row = db.get(ApplicationSetting, status_key(value))
            volume = row.value.get("volume") if row else None
        if volume:
            persistent = self.api.get("PersistentVolume", volume["name"])
            if persistent:
                self.validate_volume(persistent, name, volume)
                raise KubernetesError("RUNTIME_DRAIN_PENDING")
        keys = self.api.get("Secret", KEYS)
        if keys:
            self.owned(keys)
            self.save_data(keys, {key: content for key, content in keys.get("data", {}).items()
                                  if key != value + ".api-key"})
        for root in (self.projects, self.projects / ".uploads", self.projects / ".staging", self.signals, self.telemetry):
            purge_uuid_root(root, value)
        with Session(self.engine) as db:
            purge_repository_records(db, value)

    def validate_volume(self, persistent, name, volume):
        if not persistent:
            return
        reference = persistent.get("spec", {}).get("claimRef", {})
        if (reference.get("namespace") != self.config["namespace"] or reference.get("name") != name
                or reference.get("uid") != volume["claimUid"]):
            raise KubernetesError("K8S_RESOURCE_CONFLICT")
        if persistent.get("spec", {}).get("persistentVolumeReclaimPolicy") != "Delete":
            raise KubernetesError("K8S_VOLUME_RECLAIM_INVALID")

    def tick(self, now=None):
        now = now or utc_now()
        with Session(self.engine) as db:
            pending = pending_runtime_requests(db)
            deleted = deleted_runtime_requests(db)
        for value, deleting in [(value, True) for value in deleted] + [(value, False) for value in pending]:
            if getattr(self, "health_path", None):
                self.health_path.write_text(str(time.time()))
            with Session(self.engine) as db:
                row = db.get(ApplicationSetting, status_key(value))
                previous = dict(row.value) if row else {}
            retry = previous.get("retryAt")
            if retry:
                retry_at = datetime.fromisoformat(retry).astimezone(timezone.utc)
                legacy_drain = (deleting and previous.get("reasonCode") == "RUNTIME_DRAIN_PENDING"
                                and retry_at > now + timedelta(seconds=5))
                if retry_at > now and not legacy_drain:
                    continue
            attempt = previous.get("attempt", 0) + 1
            try:
                self.decommission(value) if deleting else self.reconcile(value)
            except KubernetesError as error:
                self.status(value, error.code, attempt, now)
            except (OSError, ValueError) as error:
                self.status(value, str(error) if str(error) in CODES else "K8S_PROVISION_FAILED", attempt, now)
            else:
                self.status(value, "RUNTIME_DECOMMISSIONED" if deleting else "RUNTIME_ACTIVE", attempt, now)
        self.sync_active()
        self.sync_builders()


def mcp_probe(endpoint, key, value, *, router=False, removed=False):
    """Real authenticated MCP handshake and repository-bound tools/list round trip."""
    import asyncio

    from mcp import ClientSession
    from mcp.client.streamable_http import streamablehttp_client

    async def check():
        async with streamablehttp_client(endpoint, headers={"X-API-Key": key}, timeout=5, sse_read_timeout=5) as streams:
            async with ClientSession(streams[0], streams[1]) as client:
                initialized = await client.initialize()
                if removed:
                    # initialize may be cached by the HTTP proxy.
                    # Prove absence from both the dynamic resource list and route.
                    cursor, seen = None, set()
                    prefix = f"codegraph://repositories/{value}/"
                    for _ in range(100):
                        resources = await client.list_resources(cursor=cursor)
                        if any(str(item.uri).startswith(prefix) for item in resources.resources):
                            return False
                        cursor = resources.nextCursor
                        if not cursor:
                            break
                        if cursor in seen:
                            return False
                        seen.add(cursor)
                    else:
                        return False
                    result = await client.call_tool("codegraph_get_index_status", {"repositoryId": value})
                    return (result.isError is True and len(result.content) == 1
                            and result.content[0].type == "text"
                            and result.content[0].text == "REPOSITORY_NOT_FOUND")
                if not router:
                    scope = (initialized.capabilities.experimental or {}).get("codegraphRepositoryScope", {})
                    if scope.get("repositoryId") != value:
                        return False
                    await client.list_tools()
                    return True
                result = await client.call_tool("codegraph_get_index_status", {"repositoryId": value})
                # Router only adds scoped metadata after the backend call succeeds.
                return not result.isError and (result.meta or {}).get("repositoryId") == value
    try:
        return asyncio.run(asyncio.wait_for(check(), timeout=15))
    except Exception:
        return False


def database_ready(engine):
    """None once PostgreSQL answers and the schema has every table/column of
    the models (migrations at head, same criterion as the manager readiness)."""
    try:
        with engine.connect() as connection:
            inspector = inspect(connection)
            tables = set(inspector.get_table_names())
            for name, table in Base.metadata.tables.items():
                if name not in tables or not set(table.columns.keys()) <= {
                        column["name"] for column in inspector.get_columns(name)}:
                    return "K8S_DATABASE_SCHEMA_PENDING"
    except SQLAlchemyError:
        return "K8S_DATABASE_UNAVAILABLE"
    return None


def wait_until(probe, *, stopped, heartbeat, sleep=time.sleep, initial=1.0, maximum=30.0):
    """exponential backoff with structured logs instead of crash/restart.

    Liveness heartbeats continue while waiting (the process is healthy); the
    readiness file is written only after the dependencies are ready."""
    delay, attempt = initial, 0
    while not stopped():
        attempt += 1
        reason = probe()
        if reason is None:
            if attempt > 1:
                log("runtime_controller_dependency_ready", attempts=attempt)
            return True
        log("runtime_controller_waiting", reasonCode=reason, attempt=attempt, retryInSeconds=delay)
        end = time.monotonic() + delay
        while not stopped() and time.monotonic() < end:
            heartbeat()
            sleep(min(1.0, max(0.0, end - time.monotonic())))
        delay = min(delay * 2, maximum)
    return False


CONFIG_PATH_DEFAULT = "/etc/codegraph-runtime/config.json"


def config_path():
    return Path(os.getenv("K8S_RUNTIME_CONFIG", CONFIG_PATH_DEFAULT))


def config_changed(path, loaded):
    """the configuration is read once at start; a different (or unreadable) file means it was changed,
    e.g. a ConfigMap update on Kubernetes, and the controller must restart to apply it."""
    try:
        return path.read_text() != loaded
    except OSError:
        return True


def serve(controller, engine, config_text=None):
    """The controller loop shared by the Kubernetes and Docker backends."""
    controller.health_path = Path("/tmp/runtime-controller-health")
    READY_PATH.unlink(missing_ok=True)
    stopped = False

    def stop(*_):
        nonlocal stopped
        stopped = True
    signal.signal(signal.SIGTERM, stop)
    signal.signal(signal.SIGINT, stop)

    def heartbeat():
        controller.health_path.write_text(str(time.time()))
    heartbeat()
    if not wait_until(lambda: database_ready(engine), stopped=lambda: stopped, heartbeat=heartbeat):
        return
    # Session lock is held by this connection, never by the short DB sessions.
    with engine.connect() as connection:
        def lock():
            return None if connection.scalar(text("SELECT pg_try_advisory_lock(740032)")) else "K8S_CONTROLLER_LOCK_BUSY"
        if not wait_until(lock, stopped=lambda: stopped, heartbeat=heartbeat):
            return
        try:
            READY_PATH.write_text(str(time.time()))
            log("runtime_controller_ready")
            while not stopped:
                # Fail closed if the lock-owning connection died/reconnected.
                if connection.invalidated:
                    raise ValueError("K8S_CONTROLLER_LOCK_LOST")
                if config_text is not None and config_changed(config_path(), config_text):
                    # exit cleanly; restartPolicy (Kubernetes) / restart policy (Compose) starts it again
                    log("runtime_controller_config_changed")
                    break
                connection.execute(text("SELECT 1"))
                heartbeat()
                try:
                    controller.tick()
                except Exception as error:
                    log("runtime_controller_poll_failed", reasonCode="K8S_CONTROLLER_POLL_FAILED",
                        errorType=type(error).__name__)
                time.sleep(5)
        finally:
            READY_PATH.unlink(missing_ok=True)
            if not connection.invalidated:
                connection.execute(text("SELECT pg_advisory_unlock(740032)"))


def main():
    if not repository_mode():
        raise ValueError("REPOSITORY_SCOPE_UNSUPPORTED")
    config_text = config_path().read_text()
    config = json.loads(config_text)
    engine = get_engine(os.environ["DATABASE_URL"])
    if engine.dialect.name != "postgresql":
        raise ValueError("K8S_POSTGRES_REQUIRED")
    serve(RuntimeController(engine, KubernetesAPI(config["namespace"]), config, mcp_probe), engine, config_text)


if __name__ == "__main__":
    main()
