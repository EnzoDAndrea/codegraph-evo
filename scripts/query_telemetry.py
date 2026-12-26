# Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
"""what the builder observes about itself while the native engine is not there to do it.

The engine writes `engine-observation.json` during an indexing; `BuilderTelemetry` writes the same file, in the same format, for
the rest of the life of the builder. One writer at a time. Nothing here may stop or fail an indexing.
"""
from __future__ import annotations

import contextlib
from datetime import datetime, timezone
import os
from pathlib import Path
import threading
import time
from uuid import uuid4

from query_generations import GenerationError, atomic_json, read_json
from repository_protocol import native_request

FILE = "engine-observation.json"
UNLIMITED = 1 << 60  # cgroup v1 writes a huge number for "no limit"


def _text(path):
    try:
        return path.read_text()[:4096].strip()
    except (OSError, ValueError):
        return ""


def _number(text):
    try:
        return float(text)
    except ValueError:
        return None


def cpu_seconds(root):
    for line in _text(root / "cpu.stat").splitlines():
        if line.startswith("usage_usec "):
            value = _number(line.split()[1])
            return None if value is None else value / 1e6
    value = _number(_text(root / "cpuacct/cpuacct.usage"))
    return None if value is None else value / 1e9


def _limit(value, unlimited):
    return (None, "unlimited") if unlimited else (value, "finite") if value and value > 0 else (None, "unavailable")


def sample(root, previous=None, now=None):
    """One sample of the container, and what the next call needs to measure the CPU between the two."""
    now = time.monotonic() if now is None else now
    second = (root / "memory.current").exists()
    if second:
        quota, _, period = _text(root / "cpu.max").partition(" ")
        memory, limit = _text(root / "memory.current"), _text(root / "memory.max")
        no_quota, no_limit = quota == "max", limit == "max"
    else:
        quota, period = _text(root / "cpu/cpu.cfs_quota_us"), _text(root / "cpu/cpu.cfs_period_us")
        memory, limit = _text(root / "memory/memory.usage_in_bytes"), _text(root / "memory/memory.limit_in_bytes")
        no_quota, no_limit = quota == "-1", (_number(limit) or 0) >= UNLIMITED
    quota, period = _number(quota), _number(period)
    cpu_limit, cpu_state = _limit(quota / period if quota and period else None, no_quota)
    memory_limit, memory_state = _limit(_number(limit), no_limit)
    used, cores, window = cpu_seconds(root), None, None
    if previous and used is not None and now > previous[0] and used >= previous[1]:
        window = now - previous[0]
        cores = (used - previous[1]) / window
    memory = int(memory) if memory.isdigit() else None
    visible = lambda state: "unavailable" if state == "unavailable" else "partial"
    value = dict(source="cgroup_v2" if second else "cgroup_v1", scope="engine_container", windowSeconds=window,
                 cpuCores=cores, cpuLimitCores=cpu_limit, cpuPercent=None, cpuLimitState=cpu_state, cpuLimitVisibility=visible(cpu_state),
                 memoryBytes=memory, memoryLimitBytes=int(memory_limit) if memory_limit else None, memoryPercent=None,
                 memoryLimitState=memory_state, memoryLimitVisibility=visible(memory_state), memoryIncludesCache=True)
    return value, None if used is None else (now, used)


class BuilderTelemetry:
    def __init__(self, directory=None, repository_id=None, *, root=Path("/sys/fs/cgroup"), period=None):
        self.directory = Path(directory) if directory else None
        self.repository_id = repository_id
        self.root = root
        if period is None:
            period = os.getenv("INDEX_OBSERVATION_POLL_SECONDS", "5")
            period = int(period) if period.isdecimal() and 1 <= int(period) <= 30 else 5
        self.period = period
        self.instance = str(uuid4())
        self.sequence = 0
        self.progress = None
        self.generation = None  # the number the engine gave to its graph
        self.previous = None
        self.native = False  # the engine is the writer
        self.lock = threading.Lock()
        self.stopping = threading.Event()

    def phase(self, name, request):
        """`preparation` before the engine, `publication` after it."""
        if name == "preparation":
            self.generation = None
        with contextlib.suppress(KeyError, TypeError):
            now = self.now()
            self.progress = dict(operationId=request["operationId"], attempt=request["attempt"], scope="global",
                                 expectedModel=request["expectedModel"], snapshots=native_request(request)["snapshots"],
                                 generation=self.generation, phase=name, phaseState="running", unit=None, processed=None, total=None,
                                 succeeded=None, skipped=None, failed=None, totalRevision=0, phaseStartedAt=now, lastAdvancedAt=now)
        self.write()

    def finish(self):
        """The operation is over: its last phase is complete, then the samples are of a builder that waits."""
        if self.progress:
            self.progress = dict(self.progress, phaseState="completed")
            self.write()
        self.progress = None

    @contextlib.contextmanager
    def engine_writes(self, request):
        with self.lock:
            self.native, self.progress = True, None
        try:
            yield
        finally:
            with self.lock:
                if self.directory:
                    with contextlib.suppress(OSError, ValueError, KeyError, TypeError, GenerationError):
                        last = read_json(self.directory / FILE, 262144)["progress"]
                        if (last["operationId"], last["attempt"]) == (request["operationId"], request["attempt"]):
                            self.generation = last["generation"]
                self.native = False

    @staticmethod
    def now():
        # whole seconds, as the engine: the order of the samples of the two writers is kept
        return datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")

    def write(self):
        if not self.directory:
            return
        try:
            with self.lock:
                if self.native:
                    return
                resources, previous = sample(self.root, self.previous)
                # a phase that changes at once after a sample has no interval worth measuring: keep the older start
                if self.previous is None or previous is None or previous[0] - self.previous[0] >= 1:
                    self.previous = previous
                self.sequence += 1
                atomic_json(self.directory / FILE, dict(
                    schemaVersion=1, engineInstanceId=self.instance, sequence=self.sequence, repositoryId=self.repository_id,
                    role="builder", sampledAt=self.now(), progress=self.progress, resources=resources))
        except (OSError, ValueError, TypeError):
            pass

    def run(self):
        while not self.stopping.is_set():
            self.write()
            self.stopping.wait(self.period)

    @contextlib.contextmanager
    def running(self):
        if not self.directory:
            yield self
            return
        worker = threading.Thread(target=self.run, name="builder-telemetry", daemon=True)
        worker.start()
        try:
            yield self
        finally:
            self.stopping.set()
            worker.join(timeout=5)
