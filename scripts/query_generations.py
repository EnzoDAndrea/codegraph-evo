# Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
"""durable immutable generations, leases and bounded collection.

Only the builder writes artifacts/active. Reader writes leases to a separate
control volume. No stored path or client supplied generation is trusted.
"""
from __future__ import annotations

import contextlib
import fcntl
import hashlib
import json
import os
from pathlib import Path
import shutil
import stat
import time
from uuid import UUID, uuid4
try:  # Installed standalone in the engine; the workspace uses the same manager source.
    from source_file_links import SourceFileLinkError, validated_source_file_link
except ModuleNotFoundError:
    from manager.source_file_links import SourceFileLinkError, validated_source_file_link



class GenerationError(Exception):
    pass


def identifier(value):
    try:
        if str(UUID(value)) == value:
            return value
    except (ValueError, TypeError, AttributeError):
        pass
    raise GenerationError("INDEX_ARGUMENT_INVALID")


def read_json(path: Path, maximum=1_048_576):
    descriptor = os.open(path, os.O_RDONLY | os.O_NOFOLLOW)
    with os.fdopen(descriptor, "rb") as stream:
        raw = stream.read(maximum + 1)
    if len(raw) > maximum:
        raise GenerationError("INDEX_PERSISTENCE_FAILED")
    return json.loads(raw)


def sync_directory(path: Path):
    descriptor = os.open(path, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        os.fsync(descriptor)
    finally:
        os.close(descriptor)


def atomic_json(path: Path, value):
    path.parent.mkdir(parents=True, exist_ok=True)
    temporary = path.parent / ("." + uuid4().hex + ".tmp")
    try:
        descriptor = os.open(temporary, os.O_CREAT | os.O_EXCL | os.O_WRONLY | os.O_NOFOLLOW, 0o600)
        with os.fdopen(descriptor, "wb") as stream:
            stream.write(json.dumps(value, sort_keys=True, separators=(",", ":"), allow_nan=False).encode())
            stream.flush()
            os.fsync(stream.fileno())
        os.replace(temporary, path)
        sync_directory(path.parent)
    finally:
        temporary.unlink(missing_ok=True)


@contextlib.contextmanager
def file_lock(path: Path, *, blocking=True, create=True):
    flags = os.O_RDWR | os.O_CREAT if create else os.O_RDONLY
    descriptor = os.open(path, flags | os.O_NOFOLLOW, 0o600)
    try:
        fcntl.flock(descriptor, fcntl.LOCK_EX | (0 if blocking else fcntl.LOCK_NB))
        yield descriptor
    finally:
        os.close(descriptor)


BUILDER_LOCK = "builder.lock"
# a lease of a reader in another process namespace is dead when it has not been renewed for this long
LEASE_SILENCE = 600


def job_mode():
    """the builder is a Job of its own, not a container beside the reader."""
    return os.getenv("CODEGRAPH_BUILDER_MODE") == "job"


def builder_alive(signals: Path):
    """whether a builder holds its lock; None where the builder is not a Job (no lock file)."""
    try:
        descriptor = os.open(signals / BUILDER_LOCK, os.O_RDONLY | os.O_NOFOLLOW)
    except FileNotFoundError:
        return None
    try:
        fcntl.flock(descriptor, fcntl.LOCK_SH | fcntl.LOCK_NB)
        return False
    except BlockingIOError:
        return True
    finally:
        os.close(descriptor)


@contextlib.contextmanager
def held(path: Path, *, wait=60):
    """An exclusive lock for a whole life, waited for: those who only look at it hold it for an instant."""
    descriptor = os.open(path, os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW, 0o600)
    try:
        deadline = time.monotonic() + wait
        while True:
            try:
                fcntl.flock(descriptor, fcntl.LOCK_EX | fcntl.LOCK_NB)
                break
            except BlockingIOError:
                if time.monotonic() >= deadline:
                    raise GenerationError("INDEX_BUSY") from None
                time.sleep(0.1)
        yield
    finally:
        os.close(descriptor)


def source_snapshots(workspace):
    """The published snapshot of each project of a workspace, from the manifests the publisher writes."""
    snapshots = []
    for directory in sorted(workspace.iterdir()):
        if directory.name.startswith("."):
            continue
        if directory.is_symlink():
            raise GenerationError("INDEX_SNAPSHOT_MISMATCH")
        if not directory.is_dir():
            continue
        manifest = directory / ".codegraph-publish.json"
        if not manifest.exists():
            continue
        value = read_json(manifest, 4096)
        snapshots.append(dict(repositoryId=value["repository_id"], jobId=value["job_id"],
                              publishGeneration=value["generation"], commitSha=value["commit_sha"],
                              treeDigest=value["tree_digest"]))
    return sorted(snapshots, key=lambda item: item["repositoryId"])


def invalidate_published(control: Path):
    atomic_json(control / "latest.json", dict(snapshots=None, model=os.getenv("EMBEDDING_MODEL", "jina-code-v2"),
                                              targetRevision=None, observedAt=time.time()))


def observe_published(control: Path, workspace: Path, signals: Path, revision=None):
    """Write what is published now, from which the freshness of an answer is told; nothing while it cannot be read."""
    try:
        if (signals / "quiesce-request").exists():
            invalidate_published(control)
            return
        with file_lock(workspace / ".publish.lock", blocking=False, create=False):
            refs = source_snapshots(workspace)
        latest = dict(snapshots=refs, model=os.getenv("EMBEDDING_MODEL", "jina-code-v2"),
                      targetRevision=revision, observedAt=time.time())
        try:
            old = read_json(control / "latest.json")
            if old["snapshots"] == refs and revision is None:
                latest["targetRevision"] = old.get("targetRevision")
        except (OSError, ValueError, KeyError):
            pass
        atomic_json(control / "latest.json", latest)
    except (OSError, ValueError, KeyError, GenerationError):
        return


def process_identity(pid):
    try:
        return Path(f"/proc/{pid}/stat").read_text().rsplit(") ", 1)[1].split()[19]
    except (OSError, IndexError):
        return None


def owner_alive(owner):
    return (type(owner.get("pid")) is int and owner.get("startTicks") is not None
            and owner["startTicks"] == process_identity(owner["pid"]))


def tree_files(root: Path, *, tolerate_missing=False, source_links=False):
    if root.is_symlink():
        raise GenerationError("INDEX_PERSISTENCE_FAILED")
    for parent, directories, files in os.walk(root, followlinks=False):
        for name in directories + files:
            path = Path(parent) / name
            try:
                mode = path.lstat().st_mode
            except FileNotFoundError:
                if tolerate_missing:
                    continue
                raise
            if stat.S_ISLNK(mode):
                if not source_links or name in directories:
                    raise GenerationError("INDEX_PERSISTENCE_FAILED")
                try:
                    validated_source_file_link(path, root)
                except SourceFileLinkError:
                    raise GenerationError("INDEX_PERSISTENCE_FAILED") from None
            elif not (stat.S_ISREG(mode) or stat.S_ISDIR(mode)):
                raise GenerationError("INDEX_PERSISTENCE_FAILED")
        for name in sorted(files):
            yield Path(parent) / name


def hash_file(path):
    digest = hashlib.sha256()
    descriptor = os.open(path, os.O_RDONLY | os.O_NOFOLLOW)
    with os.fdopen(descriptor, "rb") as stream:
        while block := stream.read(1_048_576):
            digest.update(block)
    return digest.hexdigest()


class GenerationStore:
    def __init__(self, root: Path, control: Path, *, max_bytes=None, reserve_bytes=5 * 1024**3):
        if max_bytes is None:
            quota = os.getenv("CODEGRAPH_GENERATION_STORAGE_GIB", "20")
            try:
                if not quota.isascii() or not quota.isdecimal() or int(quota) < 1:
                    raise ValueError
                max_bytes = int(quota) * 1024**3
            except ValueError:
                raise GenerationError("INDEX_STORAGE_BUDGET_INVALID") from None
        self.root = root
        self.control = control
        self.max_bytes = max_bytes
        self.reserve_bytes = reserve_bytes

    def initialize(self):
        for path in (self.root, self.control, self.control / "requests", self.control / "operations", self.control / "leases"):
            path.mkdir(parents=True, exist_ok=True)

    def path(self, generation):
        return self.root / identifier(generation)

    def active(self, *, verify=True):
        try:
            reference = read_json(self.root / "active.json")
        except FileNotFoundError:
            return None
        if reference.get("schemaVersion") != 1:
            raise GenerationError("INDEX_NOT_READY")
        try:
            return self.load(reference["generation"], verify=verify)
        except (OSError, ValueError, KeyError, GenerationError):
            if not verify or not reference.get("previousGeneration"):
                raise
            return self.load(reference["previousGeneration"], verify=True)

    def load(self, generation, *, verify=True):
        root = self.path(generation)
        marker = read_json(root / "complete.json")
        if marker.get("manifestSha256") != hash_file(root / "manifest.json"):
            raise GenerationError("INDEX_NOT_READY")
        manifest = read_json(root / "manifest.json", 16_777_216)
        if manifest.get("schemaVersion") != 1 or manifest.get("servedGeneration") != generation:
            raise GenerationError("INDEX_NOT_READY")
        evidence_version = manifest.get("resolverEvidenceVersion", 0)
        if type(evidence_version) is not int or evidence_version not in (0, 1):
            raise GenerationError("INDEX_EVIDENCE_VERSION_UNSUPPORTED")
        if verify:
            actual = {str(path.relative_to(root)): hash_file(path) for path in tree_files(root / "storage")}
            if actual != manifest["artifacts"]:
                raise GenerationError("INDEX_NOT_READY")
        return manifest

    def check_budget(self, root):
        total = 0
        measured_root = self.root.parent if os.getenv("CODEGRAPH_REPOSITORY_ID") else root
        for path in tree_files(measured_root, tolerate_missing=True):
            try:
                total += path.stat().st_size
            except FileNotFoundError:
                # Native compaction can remove a mutable temporary artifact.
                # Sealing still uses the strict scanner after the writer exits.
                continue
        self.check_space(total)
        return total

    def check_space(self, total, coming=0):
        if total > self.max_bytes or shutil.disk_usage(self.root).free - coming < self.reserve_bytes:
            raise GenerationError("INDEX_RESOURCE_LIMIT")

    def copy_budget(self, root):
        """measure everything once, then count the bytes of each file before it is written."""
        total, files, since = self.check_budget(root), 0, 0

        def spend(size):
            nonlocal total, files, since
            total, files, since = total + size, files + 1, since + size
            if total > self.max_bytes:
                raise GenerationError("INDEX_RESOURCE_LIMIT")
            if files % 64 == 0 or since >= 64 * 1024**2:
                self.check_space(total, size)
                since = 0
        return spend

    def watch_budget(self, root):
        """for a loop that waits on the engine. The free space of the disk is asked every time, which costs nothing;
        measuring every file takes about a tenth of the time at most, and 5 s never go by without it."""
        due = 0.0
        cache = self.root.parent / "cache"

        def look():
            nonlocal due
            started = time.perf_counter()
            self.check_space(0)
            if started < due:
                return
            self.check_budget(root)
            # with a repository assigned, the first measure already covers the cache
            if not os.getenv("CODEGRAPH_REPOSITORY_ID") and cache.exists():
                self.check_budget(cache)
            ended = time.perf_counter()
            due = ended + min(5, 10 * (ended - started))
        return look

    def prepare(self, generation, *, force=False):
        root = self.path(generation)
        root.mkdir(mode=0o700)
        storage = root / "storage"
        previous = self.active()
        # Copy a coherent complete baseline, never hardlink mutable RocksDB files.
        if previous is not None:
            source = self.path(previous["servedGeneration"]) / "storage"
            storage.mkdir()
            spend = self.copy_budget(root)
            for path in tree_files(source):
                destination = storage / path.relative_to(source)
                destination.parent.mkdir(parents=True, exist_ok=True)
                spend(path.stat().st_size)
                shutil.copyfile(path, destination)
            self.check_budget(root)
        else:
            storage.mkdir()
        # Force is enforced by the native operation, including cache bypass.
        return root

    def seal(self, generation, request, journal, status, *, source_root=None):
        root = self.path(generation)
        ack = journal.get("ack")
        if (journal.get("status") != "complete" or not isinstance(ack, dict)
                or ack.get("operationId") != request["operationId"] or ack.get("attempt") != request["attempt"]
                or ack.get("model") != request["expectedModel"] or ack.get("snapshots") != request["snapshots"]
                or ack.get("graph") != "complete" or ack.get("persistence") != "complete"
                or ack.get("embedding") != ("not_required" if request["expectedModel"] == "graph-only" else "complete")):
            raise GenerationError("INDEX_UNVERIFIABLE")
        self.check_budget(root)
        artifacts = {}
        for path in tree_files(root / "storage"):
            with path.open("rb") as stream:
                os.fsync(stream.fileno())
            artifacts[str(path.relative_to(root))] = hash_file(path)
        for parent, _, _ in os.walk(root / "storage", topdown=False):
            sync_directory(Path(parent))
        manifest = dict(schemaVersion=1, resolverEvidenceVersion=status.get("resolverEvidenceVersion", 0), servedGeneration=generation,
                        servedTargetRevision=request.get("targetRevision"), servedSnapshots=ack["snapshots"],
                        servedModelProfile=ack["model"], operationId=ack["operationId"], attempt=ack["attempt"],
                        artifacts=artifacts, journal=journal, indexStatus=status, committedAt=time.time())
        if source_root is not None:
            manifest["repositorySourceRoot"] = str(source_root)
        atomic_json(root / "manifest.json", manifest)
        atomic_json(root / "complete.json", {"manifestSha256": hash_file(root / "manifest.json")})
        return self.load(generation)

    def promote(self, generation):
        manifest = self.load(generation)
        previous = self.active()
        atomic_json(self.root / "active.json", {"schemaVersion": 1, "generation": generation,
                    "previousGeneration": previous["servedGeneration"] if previous else None,
                    "committedAt": time.time()})
        return manifest

    def lease(self, generation, reader_id):
        identifier(generation)
        identifier(reader_id)
        atomic_json(self.control / "leases" / f"{reader_id}.json",
                    dict(generation=generation, pid=os.getpid(), startTicks=process_identity(os.getpid()), heartbeat=time.time()))

    def collect(self, *, now=None, retain_seconds=600):
        now = time.time() if now is None else now
        active = self.active(verify=False)
        reference = read_json(self.root / "active.json") if active else {}
        protected = {active["servedGeneration"]} if active else set()
        if reference.get("previousGeneration") and now - reference.get("committedAt", 0) < retain_seconds:
            protected.add(identifier(reference["previousGeneration"]))
        for path in (self.control / "leases").glob("*.json"):
            try:
                lease = read_json(path)
                if (now - lease["heartbeat"] > LEASE_SILENCE if job_mode() else
                        os.getenv("CODEGRAPH_SHARED_PID_NAMESPACE") == "true"
                        and now - lease["heartbeat"] > 30 and not owner_alive(lease)):
                    path.unlink()
                else:
                    protected.add(identifier(lease["generation"]))
            except (OSError, ValueError, KeyError, GenerationError):
                continue
        try:
            owner = read_json(self.control / "owner.json")
            if owner_alive(owner):
                protected.add(identifier(owner["generation"]))
        except (OSError, ValueError, KeyError, GenerationError):
            pass
        collected = []
        for path in self.root.iterdir():
            try:
                identifier(path.name)
            except GenerationError:
                continue
            if path.is_symlink() or not path.is_dir() or path.name in protected:
                continue
            if now - path.stat().st_mtime < retain_seconds:
                continue
            shutil.rmtree(path)
            collected.append(path.name)
        # Operation evidence follows the manager's 90-day retention, while
        # candidate-only mirrors can go once the durable result is available.
        for path in (self.control / "operations").glob("*.json"):
            if now - path.stat().st_mtime >= 90 * 86400:
                path.unlink()
        return collected
