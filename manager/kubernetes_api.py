# Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
"""namespace-scoped Kubernetes REST client with redacted errors."""
import json
import os
from pathlib import Path
import ssl
from urllib.error import HTTPError, URLError
from urllib.parse import urlencode, quote
from urllib.request import HTTPRedirectHandler, ProxyHandler, Request, build_opener, HTTPSHandler


class KubernetesError(Exception):
    def __init__(self, code, status=None):
        super().__init__(code)
        self.code, self.status = code, status


class NoRedirect(HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        raise KubernetesError("K8S_API_UNAVAILABLE")


class KubernetesAPI:
    resources = {
        "Secret": ("/api/v1", "secrets"),
        "ConfigMap": ("/api/v1", "configmaps"),
        "PersistentVolumeClaim": ("/api/v1", "persistentvolumeclaims"),
        "Service": ("/api/v1", "services"),
        "Deployment": ("/apis/apps/v1", "deployments"),
        "Job": ("/apis/batch/v1", "jobs"),
        "StorageClass": ("/apis/storage.k8s.io/v1", "storageclasses"),
        "PersistentVolume": ("/api/v1", "persistentvolumes"),
    }

    def __init__(self, namespace, endpoint=None, token_file=None, ca_file=None):
        self.namespace = namespace
        root = Path("/var/run/secrets/kubernetes.io/serviceaccount")
        self.token_file = Path(token_file) if token_file else root / "token"
        self.endpoint = endpoint or "https://{}:{}".format(
            os.environ["KUBERNETES_SERVICE_HOST"], os.getenv("KUBERNETES_SERVICE_PORT", "443"))
        if not self.endpoint.startswith("https://"):
            raise ValueError("K8S_TLS_REQUIRED")
        context = ssl.create_default_context(cafile=str(ca_file or root / "ca.crt"))
        self.opener = build_opener(ProxyHandler({}), NoRedirect(), HTTPSHandler(context=context))

    def request(self, method, kind, name=None, body=None, selector=None):
        group, plural = self.resources[kind]
        path = (f"{group}/{plural}" if kind in {"StorageClass", "PersistentVolume"} else
                f"{group}/namespaces/{quote(self.namespace, safe='')}/{plural}")
        if name:
            path += "/" + quote(name, safe="")
        if selector:
            path += "?" + urlencode({"labelSelector": selector})
        token = self.token_file.read_text().strip()  # projected tokens rotate
        headers = {"Authorization": "Bearer " + token, "Content-Type": "application/json"}
        request = Request(self.endpoint + path, data=json.dumps(body).encode() if body else None,
                          headers=headers, method=method)
        try:
            with self.opener.open(request, timeout=10) as response:
                raw = response.read(4_194_305)
                if len(raw) > 4_194_304:
                    raise KubernetesError("K8S_RESPONSE_INVALID")
                return json.loads(raw)
        except HTTPError as error:
            status = error.code
            error.close()
            if status == 404 and method == "GET" and name:
                return None
            raise KubernetesError("K8S_ACCESS_DENIED" if status in (401, 403) else
                                  "K8S_RESOURCE_CONFLICT" if status == 409 else "K8S_API_UNAVAILABLE", status) from None
        except (OSError, URLError, ValueError):
            raise KubernetesError("K8S_API_UNAVAILABLE") from None

    def get(self, kind, name):
        return self.request("GET", kind, name)

    def list(self, kind, selector=None):
        return self.request("GET", kind, selector=selector).get("items", [])

    def create(self, body):
        return self.request("POST", body["kind"], body=body)

    def replace(self, body):
        return self.request("PUT", body["kind"], body["metadata"]["name"], body)

    def delete(self, resource):
        # UID precondition prevents deleting a replacement created by someone else.
        try:
            return self.request("DELETE", resource["kind"], resource["metadata"]["name"],
                                dict(apiVersion="v1", kind="DeleteOptions", propagationPolicy="Foreground",
                                     preconditions=dict(uid=resource["metadata"]["uid"])))
        except KubernetesError as error:
            if error.status != 404:
                raise
