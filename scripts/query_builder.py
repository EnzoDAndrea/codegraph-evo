# Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
"""Isolated singleton builder/controller.

Run in the builder cgroup, with sources and signals mounted independently of
the reader. Native journals are candidates; only active.json authorizes ACK.
"""
from __future__ import annotations

import argparse
import contextlib
import json
import logging
import os
from pathlib import Path
import signal
import shutil
import subprocess
import sys
import time
from uuid import uuid4

from query_generations import (BUILDER_LOCK, GenerationError, GenerationStore, atomic_json, file_lock, held, identifier,
                               invalidate_published, job_mode, observe_published, process_identity, read_json, source_snapshots,
                               tree_files)
from query_telemetry import BuilderTelemetry
from repository_protocol import native_request, bind_journal, check_fence


def resource_diagnostics():
    """Bounded cgroup counters; no environment, command line or source content."""
    result = {}
    for filename, key in [('memory.current', 'memoryBytes'), ('memory.max', 'memoryLimitBytes')]:
        try:
            value = (Path('/sys/fs/cgroup') / filename).read_text()[:64].strip()
            if value.isdigit():
                result[key] = int(value)
        except OSError:
            pass
    try:
        values = dict(line.split() for line in (Path('/sys/fs/cgroup/memory.events')).read_text()[:1024].splitlines())
        result.update({key: int(values[name]) for name, key in [('oom', 'oom'), ('oom_kill', 'oomKill')]
                       if values.get(name, '').isdigit()})
    except (OSError, ValueError):
        pass
    return result


def diagnostic(event, request=None, **fields):
    """Best-effort lifecycle JSON on stderr; never log arguments/exception text."""
    value = dict(event=event, timestampUnix=time.time(), pid=os.getpid(),
                 repositoryId=os.getenv('CODEGRAPH_REPOSITORY_ID'))
    if request:
        value.update(operationId=request.get('operationId'), attempt=request.get('attempt'),
                     targetRevision=request.get('targetRevision'))
    value.update(fields)
    try:
        print(json.dumps(value, separators=(',', ':')), file=sys.stderr, flush=True)
    except (OSError, ValueError, TypeError):
        pass


def native_progress(request):
    try:
        telemetry = os.getenv('CODEGRAPH_TELEMETRY_DIR')
        if not telemetry:
            return {}
        value = read_json(Path(telemetry) / 'engine-observation.json', 262144)
        if not isinstance(value, dict) or not isinstance(value.get('progress'), dict):
            return {}
        progress = value['progress']
        if (progress.get('operationId'), progress.get('attempt')) != (request['operationId'], request['attempt']):
            return {}
        if value.get('repositoryId') != os.getenv('CODEGRAPH_REPOSITORY_ID'):
            return {}
        result = {key: progress[key] for key in ('processed', 'succeeded', 'failed', 'total')
                  if type(progress.get(key)) is int}
        result.update({key: progress[key] for key in ('phase', 'unit', 'lastAdvancedAt')
                       if isinstance(progress.get(key), str) and len(progress[key]) <= 64})
        return result
    except (OSError, ValueError, KeyError, TypeError, GenerationError):
        return {}


def copy_source_snapshot(directory, source_root, sources, source_digests, *, spend=None):
    """freeze logical file bytes, never put source links in storage. `spend` is told the size of each file first."""
    for path in tree_files(directory, source_links=True):
        destination = sources / path.relative_to(source_root)
        destination.parent.mkdir(parents=True, exist_ok=True)
        if spend is not None:
            spend(path.stat().st_size)
        shutil.copyfile(path, destination)
        source_digests[str(path.relative_to(source_root))] = __import__("hashlib").sha256(destination.read_bytes()).hexdigest()


def command(workspace, model, tool, arguments):
    result = [os.getenv("CODEGRAPH_NATIVE_BINARY", "/opt/codegraph/engine/codegraph-server"),
              "--workspace", str(workspace), "--embedding-model", model,
              "--max-files", os.getenv("MAX_FILES", "200000"), "--run-tool", tool,
              "--tool-args", json.dumps(arguments, separators=(",", ":"))]
    if model == "graph-only":
        result.append("--graph-only")
    return result


class Builder:
    def __init__(self, store, workspace, signals):
        self.store = store
        self.workspace = workspace
        self.signals = signals
        self.child = None
        self.stopping = False
        self.repository_id = os.getenv("CODEGRAPH_REPOSITORY_ID")
        # a Job ends after this long without a request
        self.idle_seconds = float(os.getenv("CODEGRAPH_BUILDER_IDLE_SECONDS", "60"))
        # the engine observes itself only while it indexes
        self.telemetry = BuilderTelemetry(os.getenv("CODEGRAPH_TELEMETRY_DIR"), self.repository_id)

    def stop(self, *_):
        diagnostic('index_builder_stop', signal=_[0] if _ and type(_[0]) is int else None)
        self.stopping = True
        self.stop_child('supervisor_signal')

    def stop_child(self, reason='shutdown'):
        if self.child and self.child.poll() is None:
            diagnostic('index_native_stop', childPid=self.child.pid, reason=reason, **resource_diagnostics())
            self.child.terminate()
            try:
                self.child.wait(timeout=10)
            except subprocess.TimeoutExpired:
                diagnostic('index_native_kill', childPid=self.child.pid, reason=reason)
                self.child.kill()
                self.child.wait()
            diagnostic('index_native_stopped', childPid=self.child.pid, reason=reason,
                       exitCode=self.child.returncode, **resource_diagnostics())

    def quiesce(self):
        path = self.signals / "quiesce-request"
        try:
            request = path.read_text()
        except FileNotFoundError:
            return False
        self.invalidate_latest()
        self.stop_child('publication_quiesce')
        if len(request) != 32 or any(character not in "0123456789abcdef" for character in request):
            return True
        # The builder has no live source operation by the time the publisher
        # gets this ACK. Reader/proxy are outside this group and cgroup.
        with file_lock(self.workspace / ".publish.lock", create=False):
            if path.exists() and path.read_text() == request:
                temporary = self.signals / (".quiesce-ack-" + request + ".tmp")
                with temporary.open("w") as stream:
                    stream.write(request)
                    stream.flush()
                    os.fsync(stream.fileno())
                os.replace(temporary, self.signals / "quiesce-ack")
        return True

    def invalidate_latest(self):
        invalidate_published(self.store.control)

    def observe_latest(self, revision=None):
        observe_published(self.store.control, self.workspace, self.signals, revision)

    def run_native(self, root, request, tool, arguments):
        indexing = tool == "codegraph_reindex_workspace"
        with self.telemetry.engine_writes(request) if indexing else contextlib.nullcontext():
            return self._run_native(root, request, tool, arguments, indexing)

    def _run_native(self, root, request, tool, arguments, indexing):
        check_fence(self.store.control, request, self.repository_id)
        if self.repository_id and (self.signals / "runtime-tombstone.json").exists():
            raise GenerationError("INDEX_FAILED")
        environment = dict(os.environ, CODEGRAPH_STORAGE_ROOT=str(root / "storage"),
                           CODEGRAPH_EMBEDDING_CACHE_DB=str(self.store.root.parent / "cache" / "embeddings.db"),
                           CODEGRAPH_MANAGED_INDEX="true", CODEGRAPH_QUERY_READER="false",
                           CODEGRAPH_OPERATION_FILE=str(self.store.control / "operations" / (request["operationId"] + ".native.json")))
        if not indexing:
            environment.pop("CODEGRAPH_TELEMETRY_DIR", None)  # one writer of the observation
        output = root / "native-output.json"
        started = time.monotonic()
        next_progress = started + 60
        look = self.store.watch_budget(root)
        with output.open("wb") as stream:
            self.child = subprocess.Popen(command(self.workspace, request["expectedModel"], tool,
                                                  native_request(arguments) if indexing else arguments),
                                          env=environment, stdout=stream, stderr=None)
            diagnostic('index_native_started', request, generation=root.name,
                       childPid=self.child.pid, tool=tool, **resource_diagnostics())
            while self.child.poll() is None:
                if self.stopping or (self.signals / "quiesce-request").exists():
                    self.stop_child('supervisor_signal' if self.stopping else 'publication_quiesce')
                    raise GenerationError("INDEX_INTERRUPTED_BY_PUBLICATION")
                try:
                    look()
                except GenerationError:
                    self.stop_child('storage_budget')
                    raise
                if self.repository_id and (self.signals / "runtime-tombstone.json").exists():
                    self.stop_child('repository_deleted')
                    raise GenerationError("INDEX_FAILED")
                if indexing:
                    atomic_json(self.store.control / "latest.json", dict(snapshots=request["snapshots"],
                        model=request["expectedModel"], targetRevision=request.get("targetRevision"), observedAt=time.time()))
                if time.monotonic() >= next_progress:
                    diagnostic('index_native_progress', request, generation=root.name,
                               childPid=self.child.pid, elapsedSeconds=round(time.monotonic()-started, 3),
                               **native_progress(request), **resource_diagnostics())
                    next_progress = time.monotonic() + 60
                time.sleep(0.2)
            returncode = self.child.returncode
            diagnostic('index_native_exited', request, generation=root.name, childPid=self.child.pid,
                       tool=tool, exitCode=returncode, signal=-returncode if returncode < 0 else None,
                       elapsedSeconds=round(time.monotonic()-started, 3), outputBytes=os.fstat(stream.fileno()).st_size,
                       **native_progress(request), **resource_diagnostics())
            if self.child.returncode != 0:
                raise GenerationError("INDEX_FAILED")
        result = read_json(output)
        record = result if isinstance(result, dict) else {}
        events = record.get('events', [])
        codes = [item.get('code') for item in events if isinstance(item, dict)] if isinstance(events, list) else []
        codes = [code for code in codes if isinstance(code, str) and code.startswith('INDEX_')
                 and len(code) <= 64 and all(c.isupper() or c.isdigit() or c=='_' for c in code)]
        diagnostic('index_native_result', request, generation=root.name, tool=tool,
                   nativeStatus=record.get('status') if record.get('status') in ('complete', 'failed', 'interrupted', 'running') else 'unknown',
                   errorCodes=codes[-8:])
        return bind_journal(result, request, root.name) if indexing else result

    def execute(self, request_path):
        request_record = read_json(request_path)
        request = request_record["arguments"]
        operation = identifier(request["operationId"])
        generation = str(uuid4())
        result_path = self.store.control / "operations" / (operation + ".json")
        owner_path = self.store.control / "owner.json"
        owner = dict(pid=os.getpid(), startTicks=process_identity(os.getpid()), generation=generation,
                     operationId=operation, request=request_record, status="running")
        atomic_json(owner_path, owner)
        stage = "source_validation"
        outcome = 'failed'
        diagnostic('index_builder_stage', request, generation=generation, stage=stage)
        self.telemetry.phase("preparation", request)
        try:
            self.observe_latest(request.get("targetRevision"))
            if source_snapshots(self.workspace) != request["snapshots"]:
                raise GenerationError("INDEX_SNAPSHOT_MISMATCH")
            stage = "prepare"
            diagnostic('index_builder_stage', request, generation=generation, stage=stage)
            root = self.store.prepare(generation, force=request["force"])
            stage = "native_index"
            diagnostic('index_builder_stage', request, generation=generation, stage=stage)
            journal = self.run_native(root, request, "codegraph_reindex_workspace", request)
            if journal.get("status") != "complete":
                code = "INDEX_FAILED"
                if journal.get("status") == "interrupted":
                    code = "INDEX_INTERRUPTED_BY_PUBLICATION"
                raise GenerationError(code)
            self.telemetry.phase("publication", request)
            stage = "native_status"
            diagnostic('index_builder_stage', request, generation=generation, stage=stage)
            status = self.run_native(root, request, "codegraph_get_index_status", {})
            # Serialize the final source/target check with the publisher swap.
            with file_lock(self.workspace / ".publish.lock", create=False):
                if self.repository_id and (self.signals / "runtime-tombstone.json").exists():
                    raise GenerationError("INDEX_FAILED")
                check_fence(self.store.control, request, self.repository_id)
                if (self.signals / "quiesce-request").exists():
                    raise GenerationError("INDEX_INTERRUPTED_BY_PUBLICATION")
                if source_snapshots(self.workspace) != request["snapshots"]:
                    raise GenerationError("INDEX_SNAPSHOT_MISMATCH")
                stage = "source_copy"
                diagnostic('index_builder_stage', request, generation=generation, stage=stage)
                sources = root / "storage" / "sources"
                if sources.exists():
                    shutil.rmtree(sources)
                sources.mkdir()
                source_digests = {}
                directories = [directory for directory in self.workspace.iterdir() if directory.is_dir() and not directory.name.startswith(".")]
                if self.repository_id and len(directories) != 1:
                    raise GenerationError("INDEX_SNAPSHOT_MISMATCH")
                source_root = directories[0] if self.repository_id else self.workspace
                spend = self.store.copy_budget(root)
                for directory in directories:
                    if directory.is_dir() and not directory.name.startswith("."):
                        copy_source_snapshot(directory, source_root, sources, source_digests, spend=spend)
                atomic_json(root / "storage" / "sources-manifest.json", source_digests)
                self.store.check_budget(root)
                stage = "seal"
                diagnostic('index_builder_stage', request, generation=generation, stage=stage)
                self.store.seal(generation, request, journal, status, source_root=source_root if self.repository_id else None)
                stage = "promote"
                diagnostic('index_builder_stage', request, generation=generation, stage=stage)
                self.store.promote(generation)
                atomic_json(result_path, dict(request=request_record, journal=journal, generation=generation))
                outcome = 'success'
        except (OSError, ValueError, KeyError, GenerationError) as error:
            logging.getLogger(__name__).warning("INDEX_BUILDER_FAILURE stage=%s kind=%s errno=%s",
                stage, type(error).__name__, getattr(error,"errno",None))
            code = str(error) if isinstance(error, GenerationError) else "INDEX_PERSISTENCE_FAILED"
            diagnostic('index_builder_failed', request, generation=generation, stage=stage,
                       errorKind=type(error).__name__, errno=getattr(error, 'errno', None),
                       errorCode=code if code.startswith('INDEX_') and len(code)<=64 and all(c.isupper() or c.isdigit() or c=='_' for c in code) else 'INDEX_FAILED',
                       **resource_diagnostics())
            journal = dict(operationId=operation, attempt=request["attempt"], scope="global",
                           mode="rebuild" if request["force"] else "incremental",
                           expectedModel=request["expectedModel"], snapshots=request["snapshots"],
                           status="interrupted" if code == "INDEX_INTERRUPTED_BY_PUBLICATION" else "failed",
                           ack=None, ownerPid=os.getpid(), ownerStartTicks=None,
                           events=[dict(sequence=1, attempt=request["attempt"], timestampUnix=int(time.time()),
                                        phase="reconciliation", event="failed", code=code, counts={})])
            atomic_json(result_path, dict(request=request_record, journal=bind_journal(journal, request), generation=None))
        finally:
            diagnostic('index_builder_finished', request, generation=generation, stage=stage, outcome=outcome)
            self.child = None
            self.telemetry.finish()
            owner_path.unlink(missing_ok=True)
            request_path.unlink(missing_ok=True)
            self.observe_latest()

    def recover(self):
        # Commit is authoritative, even if the controller died before spool ACK.
        active = self.store.active()
        if active:
            operation = active["operationId"]
            request = self.store.control / "requests" / (operation + ".json")
            if request.exists():
                diagnostic('index_builder_recovered_commit', read_json(request)['arguments'], generation=active['servedGeneration'])
                atomic_json(self.store.control / "operations" / (operation + ".json"),
                            dict(request=read_json(request), journal=active["journal"], generation=active["servedGeneration"]))
                request.unlink()
        # A stopped candidate is never replayed as a new writer under the same
        # operation. Its owner is reconciled through a durable interrupted result.
        owner_path = self.store.control / "owner.json"
        if owner_path.exists():
            owner = read_json(owner_path)
            request = owner["request"]
            operation = identifier(owner["operationId"])
            diagnostic('index_builder_recovered_owner', request['arguments'], generation=owner.get('generation'),
                       previousPid=owner.get('pid'), previousStartTicks=owner.get('startTicks'),
                       reason='candidate_interrupted_before_commit')
            result_path = self.store.control / "operations" / (operation + ".json")
            if not result_path.exists():
                arguments = request["arguments"]
                journal = dict(operationId=operation, attempt=arguments["attempt"], scope="global",
                               mode="rebuild" if arguments["force"] else "incremental",
                               expectedModel=arguments["expectedModel"], snapshots=arguments["snapshots"],
                               status="interrupted", ack=None, events=[], ownerAlive=False, guardAvailable=True)
                atomic_json(result_path, dict(request=request, journal=bind_journal(journal, arguments), generation=None))
            (self.store.control / "requests" / (operation + ".json")).unlink(missing_ok=True)
            owner_path.unlink()

    def import_legacy(self, legacy):
        self.store.initialize()
        with file_lock(self.store.control / ".writer.lock", blocking=False):
            return self._import_legacy_locked(legacy)

    def _import_legacy_locked(self, legacy):
        """Explicit offline migration: copy only, never mutate legacy storage."""
        self.store.initialize()
        with file_lock(self.workspace / ".publish.lock", create=False):
            if self.store.active() is not None:
                raise GenerationError("INDEX_OPERATION_REUSED")
            generation = str(uuid4())
            root = self.store.prepare(generation)
            # Models stay in the separate cache; mutable graph/memory data are
            # copied to v1. Reject symlinks and special files before copying.
            spend = self.store.copy_budget(root)
            for path in tree_files(legacy):
                relative = path.relative_to(legacy)
                if relative.parts[0] in {"fastembed_cache", "models"}:
                    continue
                destination = root / "storage" / relative
                destination.parent.mkdir(parents=True, exist_ok=True)
                spend(path.stat().st_size)
                shutil.copyfile(path, destination)
            self.store.check_budget(root)
            # Native constructors acquire the workspace lock themselves. Only
            # the offline operator may run this importer with all legacy writers
            # stopped; release the source guard before probing the copied DB.
        request = dict(operationId=str(uuid4()), attempt=1, expectedModel=os.getenv("EMBEDDING_MODEL", "jina-code-v2"))
        from query_reader import NativeReader
        probe = NativeReader(root / "storage", self.workspace, request["expectedModel"])
        try:
            probe.call("ping", timeout=120)
            result = probe.call("tools/call", {"name": "codegraph_get_index_status", "arguments": {}})
            status = json.loads(result["content"][0]["text"])
            if not status.get("semanticReady"):
                raise GenerationError("INDEX_NOT_READY")
        finally:
            probe.close()
        ack = status.get("completionAck")
        if not isinstance(ack, dict):
            raise GenerationError("INDEX_NOT_READY")
        request.update(operationId=ack["operationId"], attempt=ack["attempt"], snapshots=ack["snapshots"],
                       scope="global", force=True, targetRevision=None)
        journal = self.run_native(root, request, "codegraph_get_index_operation", {"operationId": ack["operationId"]})
        self.store.seal(generation, request, journal, status)
        with file_lock(self.workspace / ".publish.lock", create=False):
            self.store.promote(generation)
        return generation

    def collect(self):
        """remove the generations replaced more than ten minutes ago, then end. Not a builder: a publication
        does not wait for it, and it gives way to one."""
        self.store.initialize()
        try:
            with file_lock(self.store.control / ".writer.lock", blocking=False):
                collected = self.store.collect()
        except BlockingIOError:
            diagnostic('index_collect_deferred', reason='builder_running')
            return
        diagnostic('index_collect_finished', collected=collected)

    def run(self):
        diagnostic('index_builder_boot', role='builder', sourceRevision=os.getenv('CODEGRAPH_SOURCE_REVISION'),
                   diagnosticRevision=os.getenv('CODEGRAPH_DIAGNOSTIC_REVISION'),
                   startTicks=process_identity(os.getpid()), **resource_diagnostics())
        self.store.initialize()
        for name in (signal.SIGTERM, signal.SIGINT):
            signal.signal(name, self.stop)
        # a builder that is a Job shows for its whole life that it is there. The publisher looks after it has
        # written its request, and this process reads the request after it has taken the lock: one of the two always sees the other.
        presence = held(self.signals / BUILDER_LOCK) if job_mode() else contextlib.nullcontext()
        writer = held(self.store.control / ".writer.lock") if job_mode() else file_lock(self.store.control / ".writer.lock", blocking=False)
        with presence, writer, self.telemetry.running():
            self.recover()
            if job_mode():
                self.store.collect()  # room for the new generation before it is built
            next_collection = 0
            last_work = time.monotonic()
            while not self.stopping:
                if self.quiesce():
                    last_work = time.monotonic()
                    time.sleep(0.2)
                    continue
                self.observe_latest()
                requests = sorted((self.store.control / "requests").glob("*.json"), key=lambda path: path.stat().st_mtime)
                if requests:
                    self.execute(requests[0])
                    last_work = time.monotonic()
                elif job_mode() and time.monotonic() - last_work >= self.idle_seconds:
                    diagnostic('index_builder_idle_exit', idleSeconds=self.idle_seconds)
                    break
                if time.time() >= next_collection:
                    self.store.collect()
                    next_collection = time.time() + 60
                time.sleep(0.2)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--storage", type=Path, default=Path("/generations/v1"))
    parser.add_argument("--control", type=Path, default=Path("/query-control"))
    parser.add_argument("--workspace", type=Path, default=Path(os.getenv("CODEGRAPH_WORKSPACE", "/projects")))
    parser.add_argument("--signals", type=Path, default=Path("/signals"))
    parser.add_argument("--import-legacy", type=Path)
    options = parser.parse_args()
    builder = Builder(GenerationStore(options.storage, options.control), options.workspace, options.signals)
    try:
        if options.import_legacy:
            print(builder.import_legacy(options.import_legacy))
        elif os.getenv("CODEGRAPH_BUILDER_RUN") == "collect":
            builder.collect()
        else:
            builder.run()
    except Exception as error:
        diagnostic('index_builder_process_failed', errorKind=type(error).__name__, **resource_diagnostics())
        raise
    finally:
        diagnostic('index_builder_process_exit', stopping=builder.stopping)
