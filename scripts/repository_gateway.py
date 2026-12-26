# Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
"""bounded MCP router; backend death cannot restart another UUID.

The private operator-owned registry reloads atomically; no client-selected URLs,
credential forwarding, redirects, shared engine processes or shared storage.
"""
import argparse
import copy
import json
import os
import re
import sys
from pathlib import Path
import threading
import time
from urllib.parse import urlsplit, urlunsplit, unquote
import weakref
from urllib.request import Request, build_opener, HTTPRedirectHandler, ProxyHandler
from uuid import uuid4

from query_generations import GenerationError, identifier
from query_reader import serve, query_timeout, NODE_KEYS


# router-owned, read-only discovery tool.
LIST_TOOL = "list_repositories"
LIST_TOOL_DEFINITION = {
    "name": LIST_TOOL,
    "description": ("List the repositories served by this CodeGraph MCP endpoint: repositoryId (UUID), "
                    "name, provider, repository URL without credentials, branch, runtime state and index "
                    "state. Pass the returned repositoryId to every other tool. Read-only: it never starts "
                    "a build, sync or model load."),
    "inputSchema": {"type": "object", "properties": {}, "additionalProperties": False},
    "annotations": {"title": "List repositories", "readOnlyHint": True, "destructiveHint": False,
                    "idempotentHint": True, "openWorldHint": False},
}
REPOSITORY_HINT = "Call list_repositories to obtain a valid repositoryId."
METADATA_FIELDS = {"projectName": 128, "displayName": 200, "provider": 32, "repositoryUrl": 2048, "targetBranch": 255}
STATUS_TIMEOUT = 3.0
STATUS_CODE = re.compile(r"[A-Z][A-Z0-9_]{2,63}")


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


def repository_metadata(entry):
    """Optional registry metadata (schemaVersion 1); invalid values are dropped, never fatal for routing."""
    raw = entry.get("metadata")
    if not isinstance(raw, dict):
        return {}
    metadata = {}
    for field, limit in METADATA_FIELDS.items():
        value = raw.get(field)
        if field == "repositoryUrl":
            value = public_repository_url(value)
        if isinstance(value, str) and value and len(value) <= limit and value.isprintable():
            metadata[field] = value
    return metadata


class NoRedirect(HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        raise GenerationError("REPOSITORY_ENGINE_UNAVAILABLE")


class Backend:
    def __init__(self, entry):
        self.repository_id = identifier(entry["repositoryId"])
        self.endpoint = entry["endpoint"]
        parsed = urlsplit(self.endpoint)
        if (parsed.scheme not in {"http", "https"} or not parsed.hostname or parsed.username
                or parsed.password or parsed.query or parsed.fragment):
            raise ValueError("REPOSITORY_REGISTRY_INVALID")
        key_path = Path(entry["keyFile"])
        if not key_path.is_absolute():
            raise ValueError("REPOSITORY_REGISTRY_INVALID")
        raw = key_path.read_bytes()
        if not 1 <= len(raw) <= 4096:
            raise ValueError("REPOSITORY_REGISTRY_INVALID")
        self.key = raw.decode("ascii").strip()
        if not self.key or any(ord(c) < 33 or ord(c) > 126 for c in self.key):
            raise ValueError("REPOSITORY_REGISTRY_INVALID")
        self.root = entry["workspaceRoot"].rstrip("/")
        if not self.root.startswith("/") or "/../" in self.root + "/":
            raise ValueError("REPOSITORY_REGISTRY_INVALID")
        self.query_slots = threading.BoundedSemaphore(20)

    def call(self, method, params, timeout=None):
        mutation = method == "tools/call" and params.get("name") == "codegraph_reindex_workspace"
        bounded = timeout
        if not self.query_slots.acquire(blocking=False):
            raise GenerationError("INDEX_QUERY_BUSY")
        session = None
        opener = build_opener(ProxyHandler({}), NoRedirect())
        headers = {"X-API-Key": self.key, "Content-Type": "application/json", "Accept": "application/json, text/event-stream"}

        def send(method, params, notification=False):
            request_id = str(uuid4())
            request = dict(jsonrpc="2.0", method=method, params=params)
            if not notification:
                request["id"] = request_id
            timeout = bounded or (600 if mutation else query_timeout(params))
            with opener.open(Request(self.endpoint, json.dumps(request).encode(), headers), timeout=timeout) as response:
                nonlocal session
                session = response.headers.get("Mcp-Session-Id", session)
                if session:
                    headers["Mcp-Session-Id"] = session
                if notification:
                    return {}
                if "text/event-stream" in response.headers.get("Content-Type", ""):
                    total = 0
                    for raw in response:
                        total += len(raw)
                        if total > 4_194_304:
                            raise GenerationError("REPOSITORY_ENGINE_UNAVAILABLE")
                        if raw.startswith(b"data:"):
                            value = json.loads(raw[5:])
                            if value.get("id") == request_id:
                                break
                    else:
                        raise GenerationError("REPOSITORY_ENGINE_UNAVAILABLE")
                else:
                    raw = response.read(4_194_305)
                    if len(raw) > 4_194_304:
                        raise GenerationError("REPOSITORY_ENGINE_UNAVAILABLE")
                    value = json.loads(raw)
                if "error" in value:
                    raise GenerationError("REPOSITORY_ENGINE_UNAVAILABLE")
                return value["result"]

        try:
            initialized = send("initialize", dict(protocolVersion="2024-11-05", capabilities={}, clientInfo=dict(name="codegraph-router", version="1")))
            scope = initialized.get("capabilities",{}).get("experimental",{}).get("codegraphRepositoryScope",{})
            if scope.get("version") != 1 or scope.get("repositoryId") != self.repository_id:
                raise GenerationError("REPOSITORY_SCOPE_CONFLICT")
            send("notifications/initialized", {}, notification=True)
            return send(method, params)
        except GenerationError:
            raise
        except Exception:
            raise GenerationError("REPOSITORY_ENGINE_UNAVAILABLE") from None
        finally:
            if session:
                try:
                    with opener.open(Request(self.endpoint, headers=headers, method="DELETE"), timeout=min(2, bounded or 2)):
                        pass
                except Exception:
                    pass
            self.query_slots.release()


class StatusProbe:
    """at most one in-flight index status request per runtime backend.

    The list waits on a shared deadline; a mute runtime keeps at most one
    bounded background request and is reported as not ready, never blocking
    the list or the other repositories."""

    def __init__(self):
        self.lock = threading.Lock()
        self.flights = weakref.WeakKeyDictionary()

    def start(self, backend, value, timeout):
        with self.lock:
            flight = self.flights.get(backend)
            if flight is not None:
                return flight
            flight = dict(done=threading.Event(), result=None)
            self.flights[backend] = flight

        def run():
            try:
                result = backend.call("tools/call", dict(name="codegraph_get_index_status",
                                                         arguments=dict(repositoryId=value)), timeout=timeout)
                flight["result"] = index_state(result, value)
            except GenerationError as error:
                code = str(error)
                flight["result"] = dict(ready=False, reasonCode=code if STATUS_CODE.fullmatch(code)
                                        else "REPOSITORY_ENGINE_UNAVAILABLE")
            except Exception:  # a status thread always settles its flight, never leaks details
                flight["result"] = dict(ready=False, reasonCode="REPOSITORY_ENGINE_UNAVAILABLE")
            finally:
                with self.lock:
                    if self.flights.get(backend) is flight:
                        del self.flights[backend]
                flight["done"].set()
        threading.Thread(target=run, name="repository-status", daemon=True).start()
        return flight

    @staticmethod
    def wait(flight, deadline):
        if flight["done"].wait(max(0.0, deadline - time.monotonic())) and flight["result"] is not None:
            return dict(flight["result"])
        return dict(ready=False, reasonCode="INDEX_STATUS_TIMEOUT")


STATUS_PROBE = StatusProbe()


def index_state(result, value):
    """Allow-listed index state from the runtime's codegraph_get_index_status (same data as index/status)."""
    try:
        content = result["content"][0]["text"]
        if result.get("isError"):
            return dict(ready=False, reasonCode=content if STATUS_CODE.fullmatch(content) else "INDEX_STATUS_UNAVAILABLE")
        status = json.loads(content)
        generation = status.get("queryGeneration") or {}
        state = dict(ready=status.get("queryAvailable") is True)
        try:
            state["servedGeneration"] = identifier(generation.get("servedGeneration"))
        except (GenerationError, TypeError, ValueError):
            pass
        commits = [item.get("commitSha") for item in generation.get("servedSnapshots") or []
                   if isinstance(item, dict) and item.get("repositoryId") == value]
        if commits and isinstance(commits[0], str) and re.fullmatch(r"[0-9a-f]{40}|[0-9a-f]{64}", commits[0]):
            state["commitSha"] = commits[0]
        if isinstance(status.get("semanticReady"), bool):
            state["semanticReady"] = status["semanticReady"]
        if status.get("freshness") in {"aligned", "stale", "unknown"}:
            state["freshness"] = status["freshness"]
        if not state["ready"]:
            state["reasonCode"] = "INDEX_NOT_READY"
        return state
    except (KeyError, IndexError, TypeError, ValueError, AttributeError):
        return dict(ready=False, reasonCode="INDEX_STATUS_UNAVAILABLE")


class RepositoryGateway:
    query_workers = 16
    query_capacity = 80

    def __init__(self, registry, backend_factory=Backend):
        if not isinstance(registry, dict) or registry.get("schemaVersion") != 1:
            raise ValueError("REPOSITORY_REGISTRY_INVALID")
        self.backends = {}
        self.states = {}
        self.metadata = {}
        self.catalog = None
        self.lock = threading.Lock()
        for entry in registry.get("repositories", []):
            value = identifier(entry["repositoryId"])
            if value in self.backends or entry.get("state", "active") not in {"active", "shadow", "tombstoned"}:
                raise ValueError("REPOSITORY_REGISTRY_INVALID")
            self.backends[value] = backend_factory(entry)
            self.states[value] = entry.get("state", "active")
            self.metadata[value] = repository_metadata(entry)
        self.bound = registry.get("boundRepositoryId")
        if self.bound is not None and self.bound not in self.backends:
            raise ValueError("REPOSITORY_REGISTRY_INVALID")

    def start(self):
        pass

    def close(self):
        pass

    def select(self, arguments, *, control=False):
        value = identifier(arguments["repositoryId"]) if "repositoryId" in arguments else self.bound
        inferred = set()
        for key in ("uri", "path", "filePath", "file", "directory"):
            path = arguments.get(key)
            if not isinstance(path, str) or not (path.startswith("/") or path.startswith("file://")):
                continue
            if path.startswith("file://"):
                parsed = urlsplit(path)
                if parsed.netloc not in {"", "localhost"}:
                    raise GenerationError("REPOSITORY_SCOPE_CONFLICT")
                path = unquote(parsed.path)
            if ".." in Path(path).parts:
                raise GenerationError("REPOSITORY_SCOPE_CONFLICT")
            matches = [uuid for uuid, backend in self.backends.items() if path == backend.root or path.startswith(backend.root + "/")]
            if len(matches) != 1:
                raise GenerationError("REPOSITORY_SCOPE_CONFLICT")
            inferred.add(matches[0])
        if len(inferred) > 1 or (value and inferred and value not in inferred):
            raise GenerationError("REPOSITORY_SCOPE_CONFLICT")
        if not value and inferred:
            value = next(iter(inferred))
        active = [uuid for uuid in self.backends if self.states[uuid] == "active"]
        if not value and len(active) == 1:
            value = active[0]
        if not value:
            raise GenerationError("REPOSITORY_REQUIRED")
        identifier(value)
        if value not in self.backends or (not control and (self.states[value] != "active" or self.tombstoned(value))):
            raise GenerationError("REPOSITORY_NOT_FOUND")
        if NODE_KEYS.intersection(arguments) and not arguments.get("servedGeneration"):
            raise GenerationError("INDEX_GENERATION_REQUIRED")
        return value

    @staticmethod
    def tombstoned(value):
        root = os.getenv("CODEGRAPH_SIGNAL_ROOT")
        return bool(root and (Path(root) / value / "runtime-tombstone.json").exists())

    def tools(self):
        with self.lock:
            if self.catalog is not None:
                return self.catalog
            for value, backend in self.backends.items():
                if self.states[value] != "active":
                    continue
                try:
                    catalog = copy.deepcopy(backend.call("tools/list", {}))
                except GenerationError:
                    continue
                catalog["tools"] = [tool for tool in catalog.get("tools", []) if tool.get("name") != LIST_TOOL]
                for tool in catalog["tools"]:
                    schema = tool["inputSchema"]
                    schema.setdefault("properties", {})["repositoryId"] = {
                        "type": "string", "format": "uuid", "description": "Repository UUID returned by list_repositories."}
                    if "repositoryId" not in schema.setdefault("required", []):
                        schema["required"].append("repositoryId")
                catalog["tools"].append(copy.deepcopy(LIST_TOOL_DEFINITION))
                self.catalog = catalog
                return catalog
            # discovery works with zero ready runtimes; not cached, the
            # backend catalog is added as soon as one runtime answers.
            return {"tools": [copy.deepcopy(LIST_TOOL_DEFINITION)]}

    def repositories(self, arguments):
        """identities/metadata from this registry view only;
        index state asked to each routable runtime in parallel under one deadline."""
        if arguments:
            raise GenerationError("INDEX_ARGUMENT_INVALID")
        deadline = time.monotonic() + STATUS_TIMEOUT
        items, flights = [], []
        for value in sorted(self.backends):
            state = self.states[value]
            if state == "tombstoned" or self.tombstoned(value):
                continue
            try:
                routable = self.select({"repositoryId": value}) == value
            except GenerationError:
                routable = False
            item = dict(repositoryId=value, **self.metadata[value], runtimeState=state, routable=routable)
            items.append(item)
            if routable:
                flights.append((item, STATUS_PROBE.start(self.backends[value], value, STATUS_TIMEOUT)))
            else:
                item["index"] = dict(ready=False, reasonCode="RUNTIME_NOT_ACTIVE")
        for item, flight in flights:
            item["index"] = STATUS_PROBE.wait(flight, deadline)
        payload = dict(repositories=items, count=len(items))
        return {"content": [{"type": "text", "text": json.dumps(payload, separators=(",", ":"))}]}

    def handle(self, request):
        method, params = request["method"], request.get("params") or {}
        if method == "initialize":
            return dict(protocolVersion="2024-11-05", capabilities={"tools": {}, "resources": {}, "experimental": {"codegraphRuntimeRegistry": {"version": 1, "repositories": dict(self.states)}, "codegraphExploreReliability": {"version": 1},
                "codegraphRepositoryScope": {"version": 1}, "codegraphExplore": {"version": 1},
                "codegraphQueryGeneration": {"version": 1}, "codegraphImpactEvidence": {"version": 1}}}, serverInfo={"name": "codegraph", "version": "0.20.1"})
        if method == "ping":
            return {}
        if method == "tools/list":
            return self.tools()
        if method == "resources/list":
            resources=[]
            for value in self.backends:
                try:
                    self.select({"repositoryId":value})
                except GenerationError:
                    continue
                for name in ("graph/stats","memory/stats","index/status"):
                    resources.append(dict(uri=f"codegraph://repositories/{value}/{name}",name=f"{value} {name}",mimeType="application/json"))
            return {"resources":resources}
        if method == "resources/templates/list":
            return {"resourceTemplates":[]}
        if method == "resources/read":
            uri=params.get("uri")
            if not isinstance(uri,str):
                raise GenerationError("INDEX_ARGUMENT_INVALID")
            parsed=urlsplit(uri)
            arguments={"repositoryId":params.get("repositoryId")} if params.get("repositoryId") else {}
            inner=uri
            if parsed.scheme == "codegraph" and parsed.netloc == "repositories":
                parts=parsed.path.strip("/").split("/")
                if len(parts)!=3 or parts[1]+"/"+parts[2] not in {"graph/stats","memory/stats","index/status"}:
                    raise GenerationError("INDEX_ARGUMENT_INVALID")
                if arguments.get("repositoryId",parts[0])!=parts[0]:
                    raise GenerationError("REPOSITORY_SCOPE_CONFLICT")
                arguments["repositoryId"]=parts[0]
                inner="codegraph://"+parts[1]+"/"+parts[2]
            value=self.select(arguments)
            result=self.backends[value].call(method,{"uri":inner})
            for content in result.get("contents",[]):
                content["uri"]=uri
            result.setdefault("_meta",{})["repositoryId"]=value
            return result
        if method != "tools/call":
            raise GenerationError("REPOSITORY_REQUIRED")
        arguments = params.get("arguments") or {}
        if not isinstance(arguments, dict):
            raise GenerationError("INDEX_ARGUMENT_INVALID")
        if params.get("name") == LIST_TOOL:
            return self.repositories(arguments)
        try:
            value = self.select(arguments, control=params.get("name") == "codegraph_get_index_operation")
        except GenerationError as error:
            if str(error) not in {"REPOSITORY_REQUIRED", "REPOSITORY_NOT_FOUND"}:
                raise
            # Exact code text stays the machine contract (purge probe); the hint points to discovery.
            return {"content": [{"type": "text", "text": str(error)}], "isError": True,
                    "_meta": {"codegraphHint": REPOSITORY_HINT}}
        forwarded = copy.deepcopy(params)
        forwarded["arguments"] = dict(arguments, repositoryId=value)
        result = self.backends[value].call(method, forwarded)
        if not result.get("isError") and params.get("name") != "codegraph_explore":
            result.setdefault("_meta", {})["repositoryId"] = value
        return result


class ReloadingRepositoryGateway:
    """pin one immutable routing view per request.

    Kubernetes projects ConfigMap and Secret independently. A missing/new key
    rejects the entire candidate view and is retried without disturbing A.
    Reusing unchanged backends preserves their concurrency bounds on reload.
    """
    query_workers = RepositoryGateway.query_workers
    query_capacity = RepositoryGateway.query_capacity

    def __init__(self, path, backend_factory=Backend, interval=2):
        self.path = Path(path)
        self.backend_factory = backend_factory
        self.interval = interval
        self.lock = threading.Lock()
        self.stopped = threading.Event()
        self.thread = None
        self.current = None
        self.reload()

    def reload(self):
        raw = self.path.read_bytes()
        if len(raw) > 1_048_576:
            raise ValueError("REPOSITORY_REGISTRY_INVALID")
        previous = self.current

        def backend(entry):
            candidate = self.backend_factory(entry)
            old = previous.backends.get(entry["repositoryId"]) if previous else None
            if old and all(getattr(old, field, None) == getattr(candidate, field, None)
                           for field in ("endpoint", "key", "root")):
                return old
            return candidate

        candidate = RepositoryGateway(json.loads(raw), backend)
        if (previous and candidate.states == previous.states and candidate.bound == previous.bound
                and candidate.backends == previous.backends):
            candidate.catalog = previous.catalog
        with self.lock:
            self.current = candidate

    def start(self):
        def watch():
            failed = False
            while not self.stopped.wait(self.interval):
                try:
                    self.reload()
                    failed = False
                except (OSError, ValueError, KeyError, TypeError, GenerationError):
                    if not failed:
                        print("REPOSITORY_REGISTRY_RELOAD_PENDING", file=sys.stderr, flush=True)
                    failed = True
        self.thread = threading.Thread(target=watch, name="repository-registry", daemon=True)
        self.thread.start()

    def close(self):
        self.stopped.set()
        if self.thread:
            self.thread.join(timeout=5)

    def handle(self, request):
        with self.lock:
            view = self.current
        return view.handle(request)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--registry", type=Path, required=True)
    options = parser.parse_args()
    serve(ReloadingRepositoryGateway(options.registry))
