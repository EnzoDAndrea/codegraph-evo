# Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
"""Persistent MCP gateway serving pinned, complete query generations.

The reader container has no live workspace mount. Mutation requests survive
client disconnection in the durable control spool and run in another cgroup.
"""
from __future__ import annotations

import argparse
from concurrent.futures import ThreadPoolExecutor
import copy
import json
import hashlib
import hmac
import os
from pathlib import Path
import queue
import subprocess
import sys
import threading
import time
from datetime import datetime, timezone
from uuid import uuid4

from query_generations import (GenerationError, GenerationStore, atomic_json, builder_alive, file_lock, identifier,
                               job_mode, observe_published, owner_alive, read_json)
from repository_protocol import validate_request, bind_journal


MUTATIONS = frozenset({"codegraph_reindex_workspace", "codegraph_index_files", "codegraph_index_directory",
                       "codegraph_index_markdown", "codegraph_memory_store", "codegraph_memory_invalidate",
                       "codegraph_remove_doc_source"})
NODE_KEYS = frozenset({"nodeId", "node_id", "startNodeId", "start_node_id"})
# Tools that need the generation's vectors (refused with INDEX_NOT_READY until semanticReady).
SEMANTIC_TOOLS = frozenset({"codegraph_symbol_search", "codegraph_memory_search", "codegraph_get_ai_context",
                            "codegraph_get_curated_context"})
# impact and search tools receive the served provenance (as explore
# does) and echo it, with engine and limits, in their evidenceProvenance block.
EVIDENCE_TOOLS = frozenset({"codegraph_get_callers", "codegraph_get_callees", "codegraph_analyze_impact",
                            "codegraph_find_related_tests", "codegraph_symbol_search", "codegraph_search_by_pattern",
                            "codegraph_search_text"})


# tools read page by page, each page from the generation of the first
PAGED_TOOLS = frozenset({"codegraph_search_text"})


def query_timeout(params):
    """Seconds an answer is waited for: beyond the deadline the engine itself keeps."""
    if params.get("name") == "codegraph_explore":
        return 11
    if params.get("name") == "codegraph_search_text":
        arguments = params.get("arguments")
        asked = arguments.get("timeoutMs") if isinstance(arguments, dict) else None
        return 1 + (min(asked, 10000) / 1000 if type(asked) is int and asked > 0 else 5)
    return 5


def validate_snapshot(value):
    if not isinstance(value, dict) or set(value) != {"repositoryId", "jobId", "publishGeneration", "commitSha", "treeDigest"}:
        raise GenerationError("INDEX_ARGUMENT_INVALID")
    identifier(value["repositoryId"])
    identifier(value["jobId"])
    if type(value["publishGeneration"]) is not int or not 1 <= value["publishGeneration"] <= 2**63 - 1:
        raise GenerationError("INDEX_ARGUMENT_INVALID")
    for key, sizes in (("treeDigest", (64,)), ("commitSha", (40, 64))):
        content = value[key]
        if key == "commitSha" and content is None:
            continue
        if not isinstance(content, str) or len(content) not in sizes or any(character not in "0123456789abcdef" for character in content):
            raise GenerationError("INDEX_ARGUMENT_INVALID")


def tool_result(value=None, error=None):
    return {"content": [{"type": "text", "text": error if error else json.dumps(value, separators=(",", ":"))}],
            **({"isError": True} if error else {})}


def memory_space_token(key, space):
    """HMAC-SHA256 of the memory space, as the manager's internal memory API verifies it."""
    return hmac.new(key, space.encode("ascii"), hashlib.sha256).hexdigest()


# seconds the previous generation stays warm, and the share of the container limit that must
# remain available to keep it.
WARM_SECONDS = 600
WARM_HEADROOM = 0.35


def memory_headroom(root="/sys/fs/cgroup"):
    """(available, limit) bytes of the container; None without a readable limit.

    The page cache on the inactive list is reclaimed before an OOM kill, so it is not used memory. cgroup v2, then v1.
    """
    root = Path(root)
    for limit, used, stat, key in (
            (root / "memory.max", root / "memory.current", root / "memory.stat", "inactive_file"),
            (root / "memory/memory.limit_in_bytes", root / "memory/memory.usage_in_bytes", root / "memory/memory.stat",
             "total_inactive_file")):
        try:
            total = int(limit.read_text())  # `max` (no limit) is not a number
            taken = int(used.read_text())
            fields = dict(line.split() for line in stat.read_text().splitlines() if len(line.split()) == 2)
            taken = max(0, taken - int(fields.get(key, 0)))
        except (OSError, ValueError):
            continue
        if 0 < total < 1 << 60:  # cgroup v1 writes a huge number for "no limit"
            return max(0, total - taken), total
    return None


class NativeReader:
    def __init__(self, storage, workspace, model, *, profile="graph", source_root=None):
        environment = dict(os.environ, CODEGRAPH_STORAGE_ROOT=str(storage), CODEGRAPH_QUERY_READER="true",
                           CODEGRAPH_SOURCE_SNAPSHOT_ROOT=str(storage / "sources"), CODEGRAPH_WORKSPACE_ROOT=str(source_root or workspace),
                           CODEGRAPH_MANAGED_INDEX="true", CODEGRAPH_QUERY_CATALOG="true" if storage.name == ".catalog" else "false")
        environment.pop("CODEGRAPH_OPERATION_FILE", None)
        # the engine receives only the token of its memory space, never the key
        key_file = environment.pop("MEMORY_SERVICE_KEY_FILE", None)
        if key_file and environment.get("CODEGRAPH_MEMORY_SPACE") and not environment.get("CODEGRAPH_MEMORY_TOKEN"):
            try:
                environment["CODEGRAPH_MEMORY_TOKEN"] = memory_space_token(Path(key_file).read_bytes().strip(),
                                                                          environment["CODEGRAPH_MEMORY_SPACE"])
            except OSError:
                print("MEMORY_SERVICE_KEY_UNAVAILABLE", file=sys.stderr, flush=True)
        environment.pop("CODEGRAPH_EMBEDDING_CACHE_DB", None)
        environment.pop("CODEGRAPH_TELEMETRY_DIR", None)
        binary = os.getenv("CODEGRAPH_NATIVE_BINARY", "/opt/codegraph/engine/codegraph-server")
        arguments = [binary, "--mcp", "--workspace", str(workspace), "--embedding-model", model,
                     "--profile", profile, "--max-files", os.getenv("MAX_FILES", "200000")]
        if model == "graph-only":
            arguments.append("--graph-only")
        self.process = subprocess.Popen(arguments, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                        stderr=None, env=environment, text=True, bufsize=1)
        self.pending = {}
        self.lock = threading.Lock()
        self.writer = threading.Lock()
        self.sequence = 0
        self.closed = False
        threading.Thread(target=self._responses, daemon=True).start()

    def _responses(self):
        try:
            for line in self.process.stdout:
                value = json.loads(line)
                with self.lock:
                    response = self.pending.pop(value.get("id"), None)
                if response:
                    response.put(value)
        except (OSError, ValueError):
            pass
        finally:
            with self.lock:
                for response in self.pending.values():
                    response.put(None)
                self.pending.clear()

    def call(self, method, params=None, *, timeout=5):
        response = queue.Queue(maxsize=1)
        with self.lock:
            self.sequence += 1
            request_id = self.sequence
            self.pending[request_id] = response
        try:
            with self.writer:
                self.process.stdin.write(json.dumps(dict(jsonrpc="2.0", id=request_id, method=method, params=params or {})) + "\n")
                self.process.stdin.flush()
            value = response.get(timeout=timeout)
            if value is None:
                raise GenerationError("INDEX_NOT_READY")
            if "error" in value:
                raise GenerationError("INDEX_QUERY_BUSY" if "INDEX_QUERY_BUSY" in str(value["error"]) else "INDEX_QUERY_FAILED")
            return value["result"]
        except (queue.Empty, BrokenPipeError):
            raise GenerationError("INDEX_QUERY_TIMEOUT") from None
        finally:
            with self.lock:
                self.pending.pop(request_id, None)

    def close(self):
        self.closed = True
        if self.process.poll() is None:
            self.process.terminate()
            try:
                self.process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                self.process.kill()
                self.process.wait()


class ReaderGateway:
    def __init__(self, store, workspace, *, model=None, repository_id=None):
        self.store = store
        self.workspace = workspace
        self.model = model or os.getenv("EMBEDDING_MODEL", "jina-code-v2")
        self.repository_id = identifier(repository_id) if repository_id else None
        self.readers = {}
        self.current = None
        self.lock = threading.RLock()
        self.stopping = threading.Event()
        self.initialized = threading.Event()
        self.catalog = None
        self.catalog_reader = None
        self.error = None
        # committed generation whose last load attempt failed
        self.failed_generation = None
        # with a builder that is a Job, the reader observes what is published while there is none
        self.signals = Path(os.getenv("CODEGRAPH_SIGNALS", "/signals"))
        self.published = Path(os.getenv("CODEGRAPH_PUBLISHED", "/published")) if job_mode() else None

    def start(self):
        self.store.control.mkdir(parents=True, exist_ok=True)
        for name in ("requests", "operations", "leases"):
            (self.store.control / name).mkdir(exist_ok=True)
        threading.Thread(target=self.refresh_loop, daemon=True).start()
        if self.published is not None:
            threading.Thread(target=self.observe_loop, daemon=True).start()

    def observe_loop(self):
        while not self.stopping.is_set():
            if not builder_alive(self.signals):
                observe_published(self.store.control, self.published, self.signals)
            self.stopping.wait(2)

    def refresh_loop(self):
        try:
            empty = self.store.control / ".catalog"
            empty.mkdir(exist_ok=True)
            self.catalog_reader = NativeReader(empty, self.workspace, "graph-only", profile=os.getenv("CODEGRAPH_PROFILE", "graph"))
            self.catalog = self.catalog_reader.call("tools/list", timeout=60)
            for tool in self.catalog.get("tools", []):
                schema = tool.get("inputSchema", {})
                if NODE_KEYS.intersection(schema.get("properties") or {}):
                    schema.setdefault("properties", {})["servedGeneration"] = {"type": "string", "format": "uuid"}
                    tool["description"] = (tool.get("description") or "") + " Pass servedGeneration when using a NodeId from a previous result."
                elif tool.get("name") in PAGED_TOOLS:
                    schema.setdefault("properties", {})["servedGeneration"] = {"type": "string", "format": "uuid"}
                    tool["description"] = (tool.get("description") or "") + " Pass servedGeneration of the first page with offset."
            self.initialized.set()
            if self.repository_id and os.getenv("CODEGRAPH_TELEMETRY_DIR"):
                threading.Thread(target=self.resource_loop, daemon=True).start()
            while not self.stopping.is_set():
                try:
                    reference = self.store.active(verify=False)
                    generation = reference["servedGeneration"] if reference else None
                    with self.lock:
                        known = generation in self.readers
                        if known and self.readers[generation]["native"].process.poll() is not None:
                            dead = self.readers.pop(generation)
                            (self.store.control / "leases" / (dead["lease"] + ".json")).unlink(missing_ok=True)
                            if self.current == generation:
                                self.current = None
                            known = False
                    if generation and not known and reference["servedModelProfile"] == self.model:
                        # Lease precedes validation/loading, fencing GC throughout.
                        lease_id = str(uuid4())
                        self.store.lease(generation, lease_id)
                        native = None
                        try:
                            try:
                                manifest = self.store.load(generation)
                            except (OSError, ValueError, KeyError, GenerationError):
                                previous = read_json(self.store.root / "active.json").get("previousGeneration")
                                if previous is None:
                                    raise
                                (self.store.control / "leases" / (lease_id + ".json")).unlink(missing_ok=True)
                                generation = identifier(previous)
                                self.store.lease(generation, lease_id)
                                with self.lock:
                                    if generation in self.readers:
                                        raise GenerationError("INDEX_NOT_READY")
                                manifest = self.store.load(generation)
                            if self.repository_id and (len(manifest.get("servedSnapshots", [])) != 1 or manifest["servedSnapshots"][0].get("repositoryId") != self.repository_id):
                                raise GenerationError("REPOSITORY_SCOPE_CONFLICT")
                            source_root = manifest.get("repositorySourceRoot") if self.repository_id else None
                            if self.repository_id:
                                relative = Path(source_root).relative_to(self.workspace) if isinstance(source_root,str) else None
                                if relative is None or len(relative.parts)!=1 or relative.parts[0].startswith("."):
                                    raise GenerationError("REPOSITORY_SCOPE_CONFLICT")
                            native = NativeReader(self.store.path(generation) / "storage", self.workspace, self.model,
                                                  profile=os.getenv("CODEGRAPH_PROFILE", "graph"), source_root=source_root)
                            native.call("ping", timeout=120)
                            loaded = dict(native=native, manifest=manifest, references=0, lease=lease_id, retiredAt=None,
                                          semanticReady=False, embeddingProfile=None, semanticReason=None,
                                          semanticDetail=None, semanticRetry=None, semanticCheckedAt=0)
                            self.refresh_semantic(loaded, strict=True)
                            with self.lock:
                                self.readers[generation] = loaded
                            self.failed_generation = None
                        except Exception:
                            if native:
                                native.close()
                            (self.store.control / "leases" / (lease_id + ".json")).unlink(missing_ok=True)
                            self.failed_generation = reference["servedGeneration"]
                            raise
                    with self.lock:
                        selected = generation if generation in self.readers else self.current
                        if selected != self.current:
                            if self.current in self.readers:
                                self.readers[self.current]["retiredAt"] = time.time()
                            self.current = selected
                        # Only the active and most recent predecessor are kept
                        # warm. Older NodeIds expire once in-flight calls finish.
                        retired = sorted(((saved, reader) for saved, reader in self.readers.items()
                                          if saved != self.current), key=lambda item: item[1]["retiredAt"] or 0, reverse=True)
                        previous = retired[0][0] if retired and not self.memory_short() else None
                        for saved, reader in list(self.readers.items()):
                            if (saved != self.current and reader["retiredAt"] and reader["references"] == 0
                                    and (saved != previous or time.time() - reader["retiredAt"] >= WARM_SECONDS)):
                                if saved == retired[0][0] and time.time() - reader["retiredAt"] < WARM_SECONDS:
                                    print("READER_GENERATION_RETIRED reason=MEMORY_HEADROOM", file=sys.stderr, flush=True)
                                reader["native"].close()
                                (self.store.control / "leases" / (reader["lease"] + ".json")).unlink(missing_ok=True)
                                del self.readers[saved]
                            else:
                                self.store.lease(saved, reader["lease"])
                        current = self.readers.get(self.current)
                    # the native reader becomes semantic-ready in the
                    # background; its live state is re-read every 2 s until it is.
                    if (current and self.model != "graph-only" and not current["semanticReady"]
                            and time.time() - current["semanticCheckedAt"] >= 2):
                        self.refresh_semantic(current)
                    self.error = None
                except (OSError, ValueError, KeyError, GenerationError):
                    self.error = "INDEX_NOT_READY"
                self.stopping.wait(1)
        except Exception as error:
            print("QUERY_READER_INIT_FAILED " + type(error).__name__, file=sys.stderr, flush=True)
            self.error = "INDEX_NOT_READY"
            self.initialized.set()

    def memory_short(self):
        """the container cannot keep the previous generation beside the current one."""
        headroom = memory_headroom()
        return headroom is not None and headroom[0] < headroom[1] * WARM_HEADROOM

    def refresh_semantic(self, reader, *, strict=False):
        """semantic fields from the native reader's current status."""
        try:
            status = reader["native"].call("tools/call", {"name": "codegraph_get_index_status", "arguments": {}})
            status = json.loads(status["content"][0]["text"])
        except (GenerationError, OSError, ValueError, KeyError, IndexError, TypeError):
            if strict:
                raise
            return reader
        reader.update(semanticReady=status.get("semanticReady") is True, embeddingProfile=status.get("embeddingProfile"),
                      semanticReason=status.get("semanticReason"), semanticDetail=status.get("semanticDetail"),
                      semanticRetry=status.get("semanticRetry"), semanticCheckedAt=time.time())
        return reader

    def unavailable_reason(self, committed):
        """why no generation is served yet."""
        if committed is None:
            return "NO_COMMITTED_GENERATION"
        try:
            reference = self.store.active(verify=False)
        except (OSError, ValueError, KeyError, GenerationError):
            return "GENERATION_UNREADABLE"
        if reference is None:
            return "NO_COMMITTED_GENERATION"
        if reference.get("servedModelProfile") != self.model:
            return "MODEL_PROFILE_MISMATCH"
        if self.failed_generation is not None and self.failed_generation == reference.get("servedGeneration"):
            return "GENERATION_UNREADABLE"
        return "GENERATION_LOADING"

    def resource_loop(self):
        instance = str(uuid4())
        sequence = 0
        while not self.stopping.is_set():
            try:
                result = self.catalog_reader.call("tools/call", {"name":"__codegraph_sample_resources", "arguments":{}})
                if result.get("isError"):
                    raise GenerationError("RESOURCE_SAMPLE_UNAVAILABLE")
                resources = json.loads(result["content"][0]["text"])
                sequence += 1
                atomic_json(Path(os.environ["CODEGRAPH_TELEMETRY_DIR"]) / "engine-observation.json", dict(
                    schemaVersion=1, engineInstanceId=instance, sequence=sequence,
                    repositoryId=self.repository_id, role="reader",
                    sampledAt=datetime.now(timezone.utc).isoformat(), resources=resources, progress=None))
            except (OSError, ValueError, GenerationError):
                pass
            self.stopping.wait(2)

    def provenance(self, manifest):
        try:
            latest = read_json(self.store.control / "latest.json")
        except (OSError, ValueError):
            latest = {}
        snapshots = manifest.get("servedSnapshots") if manifest else None
        fresh = "unknown"
        if snapshots is not None and isinstance(latest.get("snapshots"), list):
            if time.time() - latest.get("observedAt", 0) <= 15:
                fresh = "aligned" if snapshots == latest["snapshots"] and self.model == latest.get("model") else "stale"
        return dict(repositoryId=self.repository_id, servedGeneration=manifest.get("servedGeneration") if manifest else None,
                    servedTargetRevision=manifest.get("servedTargetRevision") if manifest else None,
                    servedSnapshots=snapshots, servedModelProfile=manifest.get("servedModelProfile") if manifest else None,
                    resolverEvidenceVersion=manifest.get("resolverEvidenceVersion", 0) if manifest else 0,
                    latestTargetRevision=latest.get("targetRevision"), freshness=fresh, observedAt=time.time())

    def operation(self, operation):
        identifier(operation)
        try:
            value = read_json(self.store.control / "operations" / (operation + ".json"))
            journal = value["journal"]
            if journal.get("status") == "complete" and value.get("generation") is None:
                raise GenerationError("INDEX_UNVERIFIABLE")
            return dict(journal, ownerAlive=False, guardAvailable=True)
        except FileNotFoundError:
            active = self.store.active(verify=False)
            if active and active["operationId"] == operation:
                return dict(active["journal"], ownerAlive=False, guardAvailable=True)
        try:
            owner = read_json(self.store.control / "owner.json")
        except FileNotFoundError:
            owner = None
        if owner and owner["operationId"] == operation:
            try:
                journal = read_json(self.store.control / "operations" / (operation + ".native.json"))
            except FileNotFoundError:
                journal = dict(operationId=operation, status="running", ack=None, events=[])
            # Candidate completion is hidden until the active commit is durable.
            alive = bool(builder_alive(self.signals)) if self.published is not None else owner_alive(owner)
            journal = dict(journal, ack=None, status="running", ownerAlive=alive, guardAvailable=False)
            if self.repository_id:
                pending = owner["request"]["arguments"]
                validate_request(pending,self.repository_id)
                journal = bind_journal(journal, pending)
            return journal
        pending = self.store.control / "requests" / (operation + ".json")
        return dict(operationId=operation, status="running" if pending.exists() else "not_found",
                    ack=None, events=[], ownerAlive=pending.exists(), guardAvailable=not pending.exists())

    def enqueue(self, arguments):
        arguments = copy.deepcopy(arguments)
        if not isinstance(arguments, dict) or set(arguments) - {"operationId", "attempt", "scope", "expectedModel", "force", "snapshots", "targetRevision", "schemaVersion", "repositoryId", "fencingEpoch", "recomputeEmbeddings"}:
            raise GenerationError("INDEX_ARGUMENT_INVALID")
        operation = identifier(arguments.get("operationId"))
        validate_request(arguments, self.repository_id)
        if (arguments.get("scope") != ("repository" if self.repository_id else "global") or type(arguments.get("attempt")) is not int
                or not 1 <= arguments["attempt"] <= 3 or type(arguments.get("force")) is not bool
                or arguments.get("expectedModel") != self.model or not isinstance(arguments.get("snapshots"), list)
                # explicit recompute of every embedding, a boolean and only with a rebuild
                or ("recomputeEmbeddings" in arguments and (type(arguments["recomputeEmbeddings"]) is not bool
                                                            or (arguments["recomputeEmbeddings"] and not arguments["force"])))):
            raise GenerationError("INDEX_ARGUMENT_INVALID")
        revision = arguments.get("targetRevision")
        if revision is not None and (type(revision) is not int or not 1 <= revision <= 2**63 - 1):
            raise GenerationError("INDEX_ARGUMENT_INVALID")
        for snapshot in arguments["snapshots"]:
            validate_snapshot(snapshot)
        arguments["snapshots"].sort(key=lambda item: item["repositoryId"])
        if len({item["repositoryId"] for item in arguments["snapshots"]}) != len(arguments["snapshots"]):
            raise GenerationError("INDEX_ARGUMENT_INVALID")
        record = dict(arguments=arguments)
        pending = self.store.control / "requests" / (operation + ".json")
        with file_lock(self.store.control / ".enqueue.lock"):
            previous = None
            try:
                previous = read_json(self.store.control / "operations" / (operation + ".json"))["request"]
            except FileNotFoundError:
                if pending.exists():
                    previous = read_json(pending)
            if previous is not None:
                if previous != record:
                    raise GenerationError("INDEX_OPERATION_REUSED")
                return operation
            if any((self.store.control / "requests").glob("*.json")) or (self.store.control / "owner.json").exists():
                raise GenerationError("INDEX_BUSY")
            if self.repository_id:
                try:
                    fence = read_json(self.store.control / "fence.json")
                except FileNotFoundError:
                    fence = {"fencingEpoch": 0}
                if arguments["fencingEpoch"] <= fence["fencingEpoch"]:
                    raise GenerationError("INDEX_LEASE_EXPIRED")
                atomic_json(self.store.control / "fence.json", dict(repositoryId=self.repository_id,
                    fencingEpoch=arguments["fencingEpoch"], operationId=operation, targetRevision=revision))
            atomic_json(pending, record)
        return operation

    def handle(self, request):
        if self.repository_id and request.get("method") == "tools/call":
            request = copy.deepcopy(request)
            supplied = (request.get("params") or {}).get("arguments") or {}
            if supplied.get("repositoryId", self.repository_id) != self.repository_id:
                raise GenerationError("REPOSITORY_SCOPE_CONFLICT")
            if (request.get("params") or {}).get("name") != "codegraph_reindex_workspace":
                supplied.pop("repositoryId", None)
            request["params"]["arguments"] = supplied
        method = request.get("method")
        params = request.get("params") or {}
        if method == "initialize":
            experimental = {"codegraphQueryGeneration": {"version": 1}, "codegraphExploreReliability": {"version": 1},
                            "codegraphImpactEvidence": {"version": 1}}
            if self.repository_id:
                experimental["codegraphRepositoryScope"] = {"version": 1,"repositoryId":self.repository_id}
                experimental["codegraphExplore"] = {"version": 1}
            return dict(protocolVersion="2024-11-05", capabilities={"tools": {}, "resources": {},
                        "experimental": experimental},
                        serverInfo={"name": "codegraph", "version": "0.20.1"})
        if method == "ping":
            return {}
        if method == "tools/list":
            if not self.initialized.wait(5) or self.catalog is None:
                raise GenerationError("INDEX_NOT_READY")
            return self.catalog
        if method == "tools/call":
            name = params.get("name")
            arguments = params.get("arguments") or {}
            if name == "codegraph_get_index_operation":
                return tool_result(self.operation(arguments.get("operationId")))
            if self.repository_id and Path(os.getenv("CODEGRAPH_RUNTIME_TOMBSTONE_PATH", "/signals/runtime-tombstone.json")).exists():
                raise GenerationError("REPOSITORY_NOT_FOUND")
            if name == "codegraph_reindex_workspace":
                operation = self.enqueue(arguments)
                while not self.stopping.wait(0.2):
                    result = self.operation(operation)
                    if result["status"] in ("complete", "failed", "interrupted"):
                        return tool_result(result)
                raise GenerationError("INDEX_MCP_UNAVAILABLE")
            if name in MUTATIONS and not (self.repository_id and name in {"codegraph_memory_store", "codegraph_memory_invalidate"} and os.getenv("CODEGRAPH_MEMORY_ROOT")):
                raise GenerationError("INDEX_OPERATION_REQUIRED")
        if method == "resources/list":
            return self.catalog_reader.call(method, params) if self.catalog_reader else {"resources": []}
        if self.repository_id and Path(os.getenv("CODEGRAPH_RUNTIME_TOMBSTONE_PATH", "/signals/runtime-tombstone.json")).exists():
            raise GenerationError("REPOSITORY_NOT_FOUND")
        with self.lock:
            generation = self.current
            if method == "tools/call":
                arguments = params.get("arguments") or {}
                if NODE_KEYS.intersection(arguments) and not arguments.get("servedGeneration"):
                    raise GenerationError("INDEX_GENERATION_REQUIRED")
                if arguments.get("servedGeneration") is not None:
                    generation = identifier(arguments["servedGeneration"])
                    if generation not in self.readers:
                        raise GenerationError("INDEX_GENERATION_EXPIRED")
            reader = self.readers.get(generation)
            if reader:
                reader["references"] += 1
        try:
            if reader and self.model != "graph-only" and not reader.get("semanticReady", False):
                semantic_call = method == "tools/call" and (params.get("name") == "codegraph_get_index_status"
                    or (params.get("arguments") or {}).get("semantic") is True
                    or (params.get("arguments") or {}).get("mode") in {"semantic", "hybrid"}
                    or params.get("name") in SEMANTIC_TOOLS)
                if semantic_call:
                    self.refresh_semantic(reader)
            manifest = reader["manifest"] if reader else None
            provenance = self.provenance(manifest)
            provenance["servedEmbeddingProfile"] = reader.get("embeddingProfile") if reader else None
            if reader and self.model != "graph-only" and not reader.get("semanticReady", False) and provenance["freshness"] == "aligned":
                provenance["freshness"] = "unknown"
            if method == "tools/call" and params.get("name") == "codegraph_get_index_status":
                result = copy.deepcopy(manifest["indexStatus"] if manifest else {"workspaces": [], "generation": None})
                try:
                    committed = identifier(read_json(self.store.root / "active.json")["generation"])
                except (OSError, ValueError, KeyError, GenerationError):
                    committed = None
                result.update(queryGeneration=provenance, queryAvailable=reader is not None,
                              semanticReady=reader.get("semanticReady", False) if reader else False,
                              embeddingProfile=reader.get("embeddingProfile") if reader else None,
                              semanticReason=reader.get("semanticReason") if reader else None,
                              semanticDetail=reader.get("semanticDetail") if reader else None,
                              semanticRetry=reader.get("semanticRetry") if reader else None,
                              queryUnavailableReason=None if reader else self.unavailable_reason(committed),
                              committedGeneration=committed)
                result["freshness"] = provenance["freshness"]
                for workspace in result["workspaces"]:
                    workspace["freshness"] = provenance["freshness"]
                return tool_result(result)
            if reader is None:
                raise GenerationError("INDEX_NOT_READY")
            if method == "tools/call":
                arguments = params.get("arguments") or {}
                semantic = (arguments.get("semantic") is True or arguments.get("mode") in {"semantic", "hybrid"}
                            or params.get("name") in SEMANTIC_TOOLS)
                if semantic and not reader.get("semanticReady", False):
                    raise GenerationError("INDEX_NOT_READY")
            if method == "tools/call" and params.get("name") == "codegraph_explore":
                params = copy.deepcopy(params)
                params["arguments"].update(repositoryId=self.repository_id, provenance=provenance)
            elif method == "tools/call" and params.get("name") in EVIDENCE_TOOLS:
                params = copy.deepcopy(params)
                params.setdefault("arguments", {})
                if params["arguments"] is None:
                    params["arguments"] = {}
                # The served generation's provenance replaces anything the client supplied.
                params["arguments"]["provenance"] = provenance
            # the engine shares one memory store handle across concurrent
            # requests, so memory tools are no longer serialized here.
            result = reader["native"].call(method, params, timeout=query_timeout(params))
            if params.get("name") != "codegraph_explore":
                result.setdefault("_meta", {})["codegraphQueryGeneration"] = provenance
            return result
        finally:
            if reader:
                with self.lock:
                    reader["references"] -= 1

    def close(self):
        self.stopping.set()
        with self.lock:
            for reader in self.readers.values():
                reader["native"].close()
                (self.store.control / "leases" / (reader["lease"] + ".json")).unlink(missing_ok=True)
        if self.catalog_reader:
            self.catalog_reader.close()


def serve(gateway, input_stream=sys.stdin, output_stream=sys.stdout):
    output_lock = threading.Lock()
    slots = threading.BoundedSemaphore(getattr(gateway, "query_capacity", 20))
    queries = ThreadPoolExecutor(max_workers=getattr(gateway, "query_workers", 4))
    mutations = ThreadPoolExecutor(max_workers=1)
    gateway.start()

    def send(request, result=None, error=None):
        if "id" not in request:
            return
        response = dict(jsonrpc="2.0", id=request["id"])
        response["error" if error else "result"] = error if error else result
        with output_lock:
            output_stream.write(json.dumps(response, separators=(",", ":")) + "\n")
            output_stream.flush()

    def respond(request):
        try:
            send(request, gateway.handle(request))
        except GenerationError as error:
            if request.get("method") == "tools/call":
                send(request, tool_result(error=str(error)))
            else:
                send(request, error=dict(code=-32602, message=str(error)))
        except (OSError, ValueError, KeyError, TypeError):
            send(request, error=dict(code=-32603, message="INDEX_QUERY_FAILED"))
        finally:
            slots.release()

    try:
        while line := input_stream.readline(1_048_578):
            if len(line) > 1_048_576:
                while line and not line.endswith("\n"):
                    line = input_stream.readline(1_048_578)
                send({"id": None}, error=dict(code=-32700, message="Invalid JSON-RPC"))
                continue
            try:
                request = json.loads(line)
                if not isinstance(request, dict) or request.get("jsonrpc") != "2.0" or not isinstance(request.get("method"), str):
                    raise ValueError()
                if request.get("params") is not None and not isinstance(request["params"], dict):
                    raise ValueError()
            except ValueError:
                send({"id": None}, error=dict(code=-32700, message="Invalid JSON-RPC"))
                continue
            if "id" not in request:
                continue
            if not slots.acquire(blocking=False):
                send(request, tool_result(error="INDEX_QUERY_BUSY"))
                continue
            if request.get("method") == "tools/call" and (request.get("params") or {}).get("name") == "codegraph_reindex_workspace":
                try:
                    # Admission happens at receipt, not after another long RPC
                    # vacates the single mutation executor.
                    if hasattr(gateway, "enqueue"):
                        gateway.enqueue((request.get("params") or {}).get("arguments") or {})
                except (GenerationError, OSError, ValueError, KeyError, TypeError) as error:
                    send(request, tool_result(error=str(error) if isinstance(error, GenerationError) else "INDEX_ARGUMENT_INVALID"))
                    slots.release()
                    continue
            executor = mutations if (request.get("params") or {}).get("name") in MUTATIONS else queries
            executor.submit(respond, request)
    finally:
        gateway.close()
        queries.shutdown(wait=True)
        mutations.shutdown(wait=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--storage", type=Path, default=Path("/generations/v1"))
    parser.add_argument("--control", type=Path, default=Path("/query-control"))
    parser.add_argument("--workspace", type=Path, default=Path(os.getenv("CODEGRAPH_WORKSPACE", "/projects")))
    options = parser.parse_args()
    serve(ReaderGateway(GenerationStore(options.storage, options.control), options.workspace,
                        repository_id=os.getenv("CODEGRAPH_REPOSITORY_ID")))
