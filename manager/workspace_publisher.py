# Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
from __future__ import annotations

import ctypes
import hashlib
import hmac
import json
import os
import re
import secrets
import shutil
import stat
import sys
import tempfile
from contextlib import contextmanager
from dataclasses import dataclass
from datetime import datetime, timedelta, timezone
from pathlib import Path

from sqlalchemy import select, text
from sqlalchemy.engine import Engine
from sqlalchemy.orm import Session

from .source_file_links import SourceFileLinkError, validated_source_file_link
from .operations import registry, event
from .codegraph_control import (
    CodeGraphQuiesceTimeout,
    release_codegraph_quiescence,
    request_codegraph_quiescence,
    wait_for_codegraph_quiescence,
)
from .job_queue import JobLease
from .models import ProjectVersion, ReindexOutbox, Repository, UpdateJob, WorkspacePublishIntent, utc_now


MANIFEST_NAME = ".codegraph-publish.json"
PUBLISH_LOCK_KEY = 0x43474D375055424C
NAME_PATTERN = re.compile(r"[A-Za-z0-9][A-Za-z0-9._-]{0,127}")
ID_PATTERN = re.compile(r"[A-Za-z0-9][A-Za-z0-9_-]{0,63}")
SHA_PATTERN = re.compile(r"[a-f0-9]{40}(?:[a-f0-9]{24})?")
REINDEX_RETRY_DELAYS = (30, 120, 600)


class WorkspacePublishError(RuntimeError):
    """``retryable`` tells the worker whether the same job may succeed on a later attempt.

    Content and configuration errors (forbidden links, Git metadata, invalid identity, wrong database)
    fail identically on every attempt and are permanent; contention, lost leases, pending recovery and
    I/O on the signal/rename paths are transient. Messages are static and never contain secrets.
    """

    retryable = False

    def __init__(self, message: str, *, retryable: bool | None = None):
        super().__init__(message)
        if retryable is not None:
            self.retryable = retryable


class WorkspaceLimitExceeded(WorkspacePublishError):
    """the tree is over the configured files/bytes limits."""


class WorkspacePublishBusy(WorkspacePublishError):
    retryable = True


class WorkspaceLeaseLost(WorkspacePublishError):
    retryable = True


class WorkspaceRecoveryRequired(WorkspacePublishError):
    retryable = True


class ReindexRetryDeferred(WorkspacePublishError):
    retryable = True


@dataclass(frozen=True)
class PublishResult:
    version_id: str
    generation: int
    commit_sha: str | None


def _as_utc(value: datetime) -> datetime:
    return value.replace(tzinfo=timezone.utc) if value.tzinfo is None else value


def _sync_directory(path: Path) -> None:
    descriptor = os.open(path, os.O_RDONLY)
    try:
        os.fsync(descriptor)
    finally:
        os.close(descriptor)


def _rename_workspace(active: Path, staging: Path, had_active: bool) -> None:
    library = ctypes.CDLL(None, use_errno=True)
    renameat2 = getattr(library, "renameat2", None)
    if renameat2 is None:
        raise WorkspacePublishError("Atomic workspace rename is unavailable")
    renameat2.argtypes = [ctypes.c_int, ctypes.c_char_p, ctypes.c_int, ctypes.c_char_p, ctypes.c_uint]
    renameat2.restype = ctypes.c_int
    flags = 2 if had_active else 1
    result = renameat2(-100, os.fsencode(staging), -100, os.fsencode(active), flags)
    if result != 0:
        raise WorkspacePublishError("Atomic workspace rename failed", retryable=True)
    _sync_directory(active.parent)
    _sync_directory(staging.parent)


def _write_atomic(path: Path, content: bytes) -> None:
    temporary = path.with_name(f".{path.name}-{secrets.token_hex(16)}.tmp")
    try:
        with temporary.open("xb") as stream:
            stream.write(content)
            stream.flush()
            os.fsync(stream.fileno())
        os.chmod(temporary, 0o600)
        temporary.replace(path)
        _sync_directory(path.parent)
    finally:
        temporary.unlink(missing_ok=True)


def _source_file_link(entry: Path, root: Path) -> bytes:
    try:
        return validated_source_file_link(entry, root)
    except SourceFileLinkError:
        raise WorkspacePublishError("Workspace contains an unsafe source file link") from None


def _validate_entry(entry: Path, root: Path, metadata: os.stat_result) -> None:
    if ".git" in entry.relative_to(root).parts:
        raise WorkspacePublishError("Workspace contains forbidden Git metadata")
    if stat.S_ISLNK(metadata.st_mode):
        _source_file_link(entry, root)
        return
    if not stat.S_ISDIR(metadata.st_mode) and (
        not stat.S_ISREG(metadata.st_mode) or metadata.st_nlink != 1
    ):
        raise WorkspacePublishError("Workspace contains a special or linked file")


def _tree_digest(root: Path, max_files: int, max_bytes: int, *, skip_manifest: bool = False) -> str:
    digest = hashlib.sha256()
    file_count = 0
    total_bytes = 0
    if root.is_symlink() or not root.is_dir():
        raise WorkspacePublishError("Workspace must be a real directory")
    for entry in sorted(root.rglob("*")):
        if skip_manifest and entry == root / MANIFEST_NAME:
            continue
        metadata = entry.lstat()
        _validate_entry(entry, root, metadata)
        relative = entry.relative_to(root)
        digest.update(relative.as_posix().encode("utf-8") + b"\0")
        if stat.S_ISDIR(metadata.st_mode):
            digest.update(b"D\0")
            continue
        file_count += 1
        total_bytes += metadata.st_size
        if file_count > max_files or total_bytes > max_bytes:
            raise WorkspaceLimitExceeded("Workspace exceeds configured limits")
        if stat.S_ISLNK(metadata.st_mode):
            digest.update(b"L\0" + hashlib.sha256(_source_file_link(entry, root)).digest())
        else:
            with entry.open("rb") as stream:
                file_digest = hashlib.file_digest(stream, "sha256")
            digest.update(b"F\0" + file_digest.digest())
    return digest.hexdigest()


def _sync_tree(root: Path) -> None:
    entries = sorted(root.rglob("*"), reverse=True)
    for entry in entries:
        metadata = entry.lstat()
        _validate_entry(entry, root, metadata)
        if stat.S_ISLNK(metadata.st_mode):
            continue  # The internal regular target and parent directory are synced separately.
        if stat.S_ISDIR(metadata.st_mode):
            _sync_directory(entry)
        else:
            with entry.open("rb") as stream:
                os.fsync(stream.fileno())
    _sync_directory(root)
    _sync_directory(root.parent)


def _clear_lease(job: UpdateJob) -> None:
    job.lease_owner = None
    job.lease_token_hash = None
    job.lease_expires_at = None
    job.heartbeat_at = None


class WorkspacePublisher:
    def __init__(
        self, engine: Engine, projects_root: Path, signal_dir: Path, *,
        quiesce_timeout: float = 60, max_files: int = 200000,
        max_bytes: int = 4096 * 1024 * 1024, allow_sqlite_for_tests: bool = False,
        reindex_retry_jitter_seconds: int = 5, reindex_retry_cap_seconds: int = 900,
        repository_id: str | None = None,
    ):
        if (quiesce_timeout <= 0 or max_files < 1 or max_bytes < 1
                or reindex_retry_jitter_seconds < 0 or reindex_retry_cap_seconds < 1):
            raise ValueError("Invalid publisher limits")
        self.engine = engine
        self.repository_id = repository_id
        self.projects_root = projects_root.resolve()
        self.signal_dir = signal_dir.resolve()
        self.quiesce_timeout = quiesce_timeout
        self.max_files = max_files
        self.max_bytes = max_bytes
        self.allow_sqlite_for_tests = allow_sqlite_for_tests
        self.reindex_retry_jitter_seconds = reindex_retry_jitter_seconds
        self.reindex_retry_cap_seconds = reindex_retry_cap_seconds

    @contextmanager
    def _session(self, *, workspace_guard: bool = True):
        if sys.platform != "linux":
            raise WorkspacePublishError("Workspace publisher requires Linux")
        if self.engine.dialect.name != "postgresql" and not (
            self.allow_sqlite_for_tests and self.engine.dialect.name == "sqlite"
        ):
            raise WorkspacePublishError("Workspace publisher requires PostgreSQL")
        import fcntl

        self.projects_root.mkdir(parents=True, exist_ok=True)
        descriptor = os.open(self.projects_root / ".publisher.lock", os.O_CREAT | os.O_RDWR | os.O_NOFOLLOW, 0o600)
        workspace_descriptor = None
        try:
            try:
                fcntl.flock(descriptor, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                raise WorkspacePublishBusy("Another workspace publisher is active") from None
            if workspace_guard:
                workspace_descriptor = os.open(self.projects_root / ".publish.lock", os.O_CREAT | os.O_RDWR | os.O_NOFOLLOW, 0o600)
                try:
                    fcntl.flock(workspace_descriptor, fcntl.LOCK_EX | fcntl.LOCK_NB)
                except BlockingIOError:
                    raise WorkspacePublishBusy("An index writer is active") from None
            with self.engine.connect() as connection:
                postgres = connection.dialect.name == "postgresql"
                if postgres:
                    acquired = connection.scalar(text("SELECT pg_try_advisory_lock(:key)"), {"key": PUBLISH_LOCK_KEY})
                    connection.commit()
                    if not acquired:
                        raise WorkspacePublishBusy("Another workspace publisher is active")
                try:
                    with Session(bind=connection, expire_on_commit=False) as db:
                        yield db
                finally:
                    if postgres:
                        try:
                            connection.rollback()
                            connection.execute(text("SELECT pg_advisory_unlock(:key)"), {"key": PUBLISH_LOCK_KEY})
                            connection.commit()
                        except Exception:
                            connection.invalidate()
        finally:
            if workspace_descriptor is not None:
                os.close(workspace_descriptor)
            os.close(descriptor)

    def _path(self, relative: str) -> Path:
        path = self.projects_root / relative
        if path.is_absolute() and self.projects_root not in path.parents:
            raise WorkspaceRecoveryRequired("Invalid workspace path")
        if ".." in Path(relative).parts or Path(relative).is_absolute():
            raise WorkspaceRecoveryRequired("Invalid workspace path")
        for ancestor in (path, *path.parents):
            if ancestor == self.projects_root:
                break
            if ancestor.is_symlink():
                raise WorkspaceRecoveryRequired("Workspace path contains a link")
        return path

    def _digest(self, path: Path, *, skip_manifest: bool = False) -> str:
        return _tree_digest(path, self.max_files, self.max_bytes, skip_manifest=skip_manifest)

    def _fenced_job(self, db: Session, lease: JobLease) -> tuple[UpdateJob, Repository]:
        repository_id = db.scalar(select(UpdateJob.repository_id).where(UpdateJob.id == lease.job_id))
        repository = db.scalar(
            select(Repository).where(Repository.id == repository_id).with_for_update()
            .execution_options(populate_existing=True)
        )
        job = db.scalar(
            select(UpdateJob).where(UpdateJob.id == lease.job_id).with_for_update()
            .execution_options(populate_existing=True)
        )
        valid = (
            job is not None and repository is not None and job.repository_id == repository.id
            and job.status in ("RUNNING", "DEPLOYING") and job.attempt == lease.attempt
            and job.lease_owner == lease.worker_id and job.lease_token_hash is not None
            and hmac.compare_digest(job.lease_token_hash, hashlib.sha256(lease.token.encode()).hexdigest())
            and job.lease_expires_at is not None and _as_utc(job.lease_expires_at) > utc_now()
        )
        if not valid:
            raise WorkspaceLeaseLost("Workspace publish lease is invalid or expired")
        if repository.deleted_at is not None or not repository.enabled:
            raise WorkspacePublishError("Repository is not enabled")
        return job, repository

    def _preflight(self, staging: Path, active: Path) -> None:
        if staging.stat().st_dev != active.parent.stat().st_dev:
            raise WorkspacePublishError("Workspace and staging must share a filesystem")
        if active.exists() and active.stat().st_dev != staging.stat().st_dev:
            raise WorkspacePublishError("Workspace and staging must share a filesystem")
        with tempfile.TemporaryDirectory(prefix=".publish-probe-", dir=staging.parent) as directory:
            first, second = Path(directory) / "first", Path(directory) / "second"
            first.mkdir()
            second.mkdir()
            _rename_workspace(first, second, True)
            _rename_workspace(Path(directory) / "absent", first, False)

    @staticmethod
    def _validate_job_source(job: UpdateJob) -> None:
        if job.source == "MANUAL_UPLOAD":
            if job.requested_commit_sha is not None or not SHA_PATTERN.fullmatch(job.upload_digest or ""):
                raise WorkspacePublishError("Invalid manual upload digest")
        elif not SHA_PATTERN.fullmatch(job.requested_commit_sha or "") or job.upload_digest is not None:
            raise WorkspacePublishError("Invalid requested commit SHA")

    @staticmethod
    def _manifest_content(
        repository: Repository, job: UpdateJob, generation: int, tree_digest: str,
    ) -> bytes:
        manifest = {
            "repository_id": repository.id, "job_id": job.id, "generation": generation,
            "commit_sha": job.requested_commit_sha, "tree_digest": tree_digest,
        }
        if job.upload_digest is not None:
            manifest["upload_digest"] = job.upload_digest
        return json.dumps(manifest, sort_keys=True, separators=(",", ":")).encode("ascii")

    def _prepare(self, db: Session, lease: JobLease, staging_dir: Path) -> WorkspacePublishIntent:
        # the row locks of _fenced_job are held only for the short reads and the final write; hashing,
        # manifest and fsync of a large tree run without them (the publisher lock still excludes other
        # publishers), so the job heartbeat and the index runner never wait on them.
        job, repository = self._fenced_job(db, lease)
        if self.repository_id and repository.id != self.repository_id:
            raise WorkspaceLeaseLost("REPOSITORY_SCOPE_CONFLICT")
        if not NAME_PATTERN.fullmatch(repository.project_name) or not all(
            ID_PATTERN.fullmatch(value) for value in (repository.id, job.id)
        ):
            raise WorkspacePublishError("Invalid workspace identity")
        self._validate_job_source(job)
        repository_id, project_name, job_id = repository.id, repository.project_name, job.id
        current_commit_sha = repository.current_commit_sha
        staging_relative = f".staging/{repository_id}/{job_id}-{lease.attempt}"
        staging = self._path(staging_relative)
        active = self._path(project_name)
        if staging_dir.absolute() != staging or (staging / MANIFEST_NAME).exists():
            raise WorkspacePublishError("Unexpected staging path or reserved manifest")
        previous_version = db.scalar(
            select(ProjectVersion).where(ProjectVersion.repository_id == repository_id)
            .order_by(ProjectVersion.generation.desc()).limit(1)
        )
        previous_version_id = previous_version.id if previous_version else None
        generation = previous_version.generation + 1 if previous_version else 1
        db.rollback()

        tree_digest = self._digest(staging)
        self._preflight(staging, active)
        had_active = active.exists()
        previous_digest = self._digest(active) if had_active else None

        job, repository = self._fenced_job(db, lease)
        latest = db.scalar(
            select(ProjectVersion.id).where(ProjectVersion.repository_id == repository_id)
            .order_by(ProjectVersion.generation.desc()).limit(1)
        )
        if (repository.id, repository.project_name, job.id) != (repository_id, project_name, job_id) \
                or repository.current_commit_sha != current_commit_sha or latest != previous_version_id:
            raise WorkspacePublishError("Repository changed while the workspace was prepared")
        content = self._manifest_content(repository, job, generation, tree_digest)
        db.rollback()
        with (staging / MANIFEST_NAME).open("xb") as stream:
            stream.write(content)
            stream.flush()
            os.fsync(stream.fileno())
        _sync_tree(staging)

        job, repository = self._fenced_job(db, lease)
        if repository.current_commit_sha != current_commit_sha or db.scalar(
            select(ProjectVersion.id).where(ProjectVersion.repository_id == repository_id)
            .order_by(ProjectVersion.generation.desc()).limit(1)
        ) != previous_version_id:
            raise WorkspacePublishError("Repository changed while the workspace was prepared")
        intent = WorkspacePublishIntent(
            repository_id=repository_id, job_id=job_id, request_id=secrets.token_hex(16),
            generation=generation, active_path=project_name, staging_path=staging_relative,
            had_active=had_active, previous_tree_digest=previous_digest,
            previous_commit_sha=current_commit_sha,
            previous_version_id=previous_version_id,
            commit_sha=job.requested_commit_sha, upload_digest=job.upload_digest,
            manifest_digest=hashlib.sha256(content).hexdigest(),
            status="PREPARED",
        )
        job.status = "DEPLOYING"
        db.add(intent)
        from .index_latest import require_full_before_publication
        target = require_full_before_publication(db)
        if previous_version_id is None:
            target.full_required = True
            target.fulfilled_revision = None
        db.commit()
        return intent

    def _matches_new(self, path: Path, intent: WorkspacePublishIntent) -> bool:
        manifest_path = path / MANIFEST_NAME
        if manifest_path.is_symlink() or not manifest_path.is_file() or manifest_path.stat().st_size > 4096:
            return False
        content = manifest_path.read_bytes()
        if hashlib.sha256(content).hexdigest() != intent.manifest_digest:
            return False
        manifest = json.loads(content)
        expected = {
            "repository_id": intent.repository_id, "job_id": intent.job_id,
            "generation": intent.generation, "commit_sha": intent.commit_sha,
            "tree_digest": self._digest(path, skip_manifest=True),
        }
        if intent.upload_digest is not None:
            expected["upload_digest"] = intent.upload_digest
        return manifest == expected

    def _outcome(self, intent: WorkspacePublishIntent) -> str:
        active, staging = self._path(intent.active_path), self._path(intent.staging_path)
        if self._matches_new(active, intent):
            recovery_valid = (
                self._digest(staging) == intent.previous_tree_digest
                if intent.had_active else not staging.exists()
            )
            if recovery_valid:
                return "PUBLISHED"
        elif self._matches_new(staging, intent):
            previous_valid = (
                self._digest(active) == intent.previous_tree_digest
                if intent.had_active else not active.exists()
            )
            if previous_valid:
                return "PREPARED"
        raise WorkspaceRecoveryRequired("Workspace publish outcome is inconsistent")

    def _persist_publication(self, db: Session, intent: WorkspacePublishIntent) -> ProjectVersion:
        repository = db.scalar(select(Repository).where(Repository.id == intent.repository_id).with_for_update())
        job = db.scalar(select(UpdateJob).where(UpdateJob.id == intent.job_id).with_for_update())
        version = db.scalar(select(ProjectVersion).where(ProjectVersion.job_id == intent.job_id))
        if version is not None:
            if (version.manifest_digest, version.generation, version.commit_sha, version.upload_digest) != (
                intent.manifest_digest, intent.generation, intent.commit_sha, intent.upload_digest
            ) or db.scalar(select(ReindexOutbox.id).where(ReindexOutbox.version_id == version.id)) is None:
                raise WorkspaceRecoveryRequired("Published version metadata is inconsistent")
            return version
        version = ProjectVersion(
            repository_id=intent.repository_id, job_id=intent.job_id, generation=intent.generation,
            source=job.source, commit_sha=intent.commit_sha, previous_version_id=intent.previous_version_id,
            upload_digest=intent.upload_digest, manifest_digest=intent.manifest_digest,
        )
        db.add(version)
        db.flush()
        db.add(ReindexOutbox(
            repository_id=intent.repository_id, version_id=version.id, job_id=intent.job_id,
            signal_generation=secrets.token_hex(16), status="PENDING", correlation_id=job.correlation_id,
        ))
        repository.previous_commit_sha = intent.previous_commit_sha
        repository.current_commit_sha = intent.commit_sha
        repository.last_synchronized_at = utc_now()
        repository.status = "SYNCED"
        job.previous_commit_sha = intent.previous_commit_sha
        job.deployed_commit_sha = intent.commit_sha
        job.status = "CODE_UPDATED"
        intent.status = "PUBLISHED"
        from .index_latest import sync_latest_target
        sync_latest_target(db)
        db.commit()
        event('workspace_published', correlation_id=job.correlation_id, job_id=job.id,
              repository_id=job.repository_id, state='CODE_UPDATED')
        return version

    def _retry_delay(self, attempt_count: int) -> int:
        base = REINDEX_RETRY_DELAYS[min(max(attempt_count - 1, 0), len(REINDEX_RETRY_DELAYS) - 1)]
        jitter = secrets.randbelow(self.reindex_retry_jitter_seconds + 1) if self.reindex_retry_jitter_seconds else 0
        return min(base + jitter, self.reindex_retry_cap_seconds)

    def _schedule_reindex_retry(self, db: Session, outbox: ReindexOutbox) -> None:
        outbox.last_error_code = "REINDEX_SIGNAL_WRITE_FAILED"
        outbox.available_at = utc_now() + timedelta(seconds=self._retry_delay(outbox.attempt_count))
        db.commit()

    def _request_reindex(self, db: Session, outbox: ReindexOutbox, job: UpdateJob) -> None:
        newly_requested = outbox.status == "PENDING"
        if outbox.status == "PENDING":
            now = utc_now()
            if _as_utc(outbox.available_at) > now:
                raise ReindexRetryDeferred("Reindex notification retry is not due")
            outbox.attempt_count += 1
            outbox.last_attempt_at = now
            db.commit()
            try:
                self._signal(outbox.signal_generation)
            except OSError:
                self._schedule_reindex_retry(db, outbox)
                raise WorkspacePublishError("Reindex signal write failed", retryable=True) from None
            outbox.status = "REQUESTED"
            outbox.requested_at = outbox.requested_at or utc_now()
            outbox.last_error_code = None
        job.status = "REINDEX_REQUESTED"
        job.updated_at = utc_now()
        _clear_lease(job)
        db.commit()
        if newly_requested:
            registry.inc('reindex_requests_total', source=job.source)
        event('reindex_requested', correlation_id=job.correlation_id, job_id=job.id,
              repository_id=job.repository_id, state='REINDEX_REQUESTED')

    def _finalize_requested_jobs(self, db: Session) -> None:
        jobs = db.scalars(
            select(UpdateJob)
            .join(ReindexOutbox, ReindexOutbox.job_id == UpdateJob.id)
            .where(ReindexOutbox.status == "REQUESTED", UpdateJob.status == "REINDEX_REQUESTED", *([UpdateJob.repository_id == self.repository_id] if self.repository_id else []))
            .with_for_update(skip_locked=True)
        ).all()
        if not jobs:
            return
        for job in jobs:
            job.status = "SUCCESS"
            job.error_code = None  # a successful job keeps no error of an earlier attempt
            job.completed_at = job.completed_at or utc_now()
            job.duration_seconds = (
                (_as_utc(job.completed_at) - _as_utc(job.started_at)).total_seconds()
                if job.started_at else None
            )
            job.updated_at = utc_now()
            _clear_lease(job)
        db.commit()
        for job in jobs:
            registry.observe('update_duration_seconds', job.duration_seconds or 0, source=job.source, outcome='success')
            event('job_completed', correlation_id=job.correlation_id, job_id=job.id,
                  repository_id=job.repository_id, state='SUCCESS')

    def _notify_pending_outbox(self, db: Session) -> None:
        outbox = db.scalar(
            select(ReindexOutbox)
            .where(ReindexOutbox.status == "PENDING", *([ReindexOutbox.repository_id == self.repository_id] if self.repository_id else []), ReindexOutbox.available_at <= utc_now())
            .order_by(ReindexOutbox.created_at, ReindexOutbox.id)
            .with_for_update(skip_locked=True)
        )
        if outbox is None:
            return
        job = db.scalar(select(UpdateJob).where(UpdateJob.id == outbox.job_id).with_for_update())
        if job is None:
            raise WorkspaceRecoveryRequired("Reindex outbox references a missing job")
        self._request_reindex(db, outbox, job)
        self._finalize_requested_jobs(db)

    def _signal(self, generation: str) -> None:
        self.signal_dir.mkdir(parents=True, exist_ok=True)
        _write_atomic(self.signal_dir / "reindex", generation.encode("ascii"))

    def _complete(self, db: Session, intent: WorkspacePublishIntent, version: ProjectVersion) -> PublishResult:
        outbox = db.scalar(select(ReindexOutbox).where(ReindexOutbox.version_id == version.id).with_for_update())
        job = db.get(UpdateJob, intent.job_id)
        self._request_reindex(db, outbox, job)
        if not release_codegraph_quiescence(self.signal_dir, intent.request_id):
            raise WorkspaceRecoveryRequired("Publish quiesce ownership was lost before resume")
        intent.status = "COMPLETED"
        job.status = "SUCCESS"
        job.error_code = None
        job.completed_at = job.completed_at or utc_now()
        job.duration_seconds = (_as_utc(job.completed_at) - _as_utc(job.started_at)).total_seconds() if job.started_at else None
        job.updated_at = utc_now()
        db.commit()
        registry.observe('update_duration_seconds', job.duration_seconds or 0, source=job.source, outcome='success')
        event('job_completed', correlation_id=job.correlation_id, job_id=job.id,
              repository_id=job.repository_id, state='SUCCESS')
        return PublishResult(version.id, version.generation, version.commit_sha)

    def _abort(self, db: Session, intent: WorkspacePublishIntent, error_code: str) -> None:
        db.rollback()
        if self._outcome(intent) != "PREPARED":
            raise WorkspaceRecoveryRequired("Cannot abort a workspace that was already published")
        job = db.scalar(select(UpdateJob).where(UpdateJob.id == intent.job_id).with_for_update())
        newly_failed = job.status != 'FAILED'
        job.status = "FAILED"
        job.error_code = error_code
        job.error_message = "Workspace publish stopped before the atomic swap"
        job.completed_at = utc_now()
        job.duration_seconds = (_as_utc(job.completed_at) - _as_utc(job.started_at)).total_seconds() if job.started_at else 0
        _clear_lease(job)
        db.commit()
        if newly_failed:
            registry.inc('update_jobs_failed_total', source=job.source)
            registry.observe('update_duration_seconds', job.duration_seconds, source=job.source, outcome='failure')
            event('workspace_publish_failed', correlation_id=job.correlation_id, job_id=job.id, error_code=error_code)
        if (self.signal_dir / "quiesce-request").exists():
            if not release_codegraph_quiescence(self.signal_dir, intent.request_id):
                raise WorkspaceRecoveryRequired("Cannot release another publish request")
        intent.status = "COMPLETED"
        db.commit()

    def publish(self, lease: JobLease, staging_dir: Path) -> PublishResult:
        with self._session(workspace_guard=False) as db:
            pending = db.scalar(select(WorkspacePublishIntent.id).where(WorkspacePublishIntent.status != "COMPLETED", *([WorkspacePublishIntent.repository_id == self.repository_id] if self.repository_id else [])))
            if pending or (self.signal_dir / "quiesce-request").exists():
                raise WorkspacePublishBusy("Workspace reconciliation is required before another publish")
            intent = self._prepare(db, lease, staging_dir)
            intent_id, request_id = intent.id, intent.request_id
        try:
            request_codegraph_quiescence(
                self.signal_dir, self.quiesce_timeout, request_id=request_id, release_on_timeout=False,
            )
        except CodeGraphQuiesceTimeout:
            with self._session() as db:
                intent = db.get(WorkspacePublishIntent, intent_id)
                if intent.status == "COMPLETED":
                    version = db.scalar(select(ProjectVersion).where(ProjectVersion.job_id == intent.job_id))
                    return PublishResult(version.id, version.generation, version.commit_sha)
                self._abort(db, intent, "QUIESCE_TIMEOUT")
            raise
        with self._session() as db:
            intent = db.get(WorkspacePublishIntent, intent_id)
            if intent.status == "COMPLETED":
                version = db.scalar(select(ProjectVersion).where(ProjectVersion.job_id == intent.job_id))
                return PublishResult(version.id, version.generation, version.commit_sha)
            if self._outcome(intent) != "PREPARED":
                raise WorkspaceRecoveryRequired("Workspace changed before publish")
            try:
                self._fenced_job(db, lease)
            except WorkspaceLeaseLost:
                self._abort(db, intent, "LEASE_LOST")
                raise
            _rename_workspace(self._path(intent.active_path), self._path(intent.staging_path), intent.had_active)
            version = self._persist_publication(db, intent)
            return self._complete(db, intent, version)

    def reconcile_pending(self) -> PublishResult | None:
        with self._session(workspace_guard=False) as db:
            intent = db.scalar(select(WorkspacePublishIntent).where(WorkspacePublishIntent.status != "COMPLETED", *([WorkspacePublishIntent.repository_id == self.repository_id] if self.repository_id else [])))
            if intent is None:
                if (self.signal_dir / "quiesce-request").exists():
                    raise WorkspaceRecoveryRequired("Unowned quiesce request requires operator review")
                self._finalize_requested_jobs(db)
                self._notify_pending_outbox(db)
                return None
            outbox = db.scalar(select(ReindexOutbox).where(ReindexOutbox.job_id == intent.job_id))
            if outbox is not None and outbox.status == "PENDING" and _as_utc(outbox.available_at) > utc_now():
                return None
            intent_id = intent.id
            request_path = self.signal_dir / "quiesce-request"
            if request_path.exists():
                if request_path.read_text(encoding="ascii") != intent.request_id:
                    raise WorkspaceRecoveryRequired("Quiesce request does not match the publish journal")
                existing_request = True
            else:
                intent.request_id = secrets.token_hex(16)
                db.commit()
                existing_request = False
            request_id = intent.request_id
        if existing_request:
            wait_for_codegraph_quiescence(self.signal_dir, request_id, self.quiesce_timeout)
        else:
            request_codegraph_quiescence(
                self.signal_dir, self.quiesce_timeout, request_id=request_id, release_on_timeout=False,
            )
        with self._session() as db:
            intent = db.get(WorkspacePublishIntent, intent_id)
            if intent.status == "COMPLETED":
                version = db.scalar(select(ProjectVersion).where(ProjectVersion.job_id == intent.job_id))
                return PublishResult(version.id, version.generation, version.commit_sha)
            outcome = self._outcome(intent)
            if outcome == "PREPARED":
                if intent.status != "PREPARED":
                    raise WorkspaceRecoveryRequired("Published workspace unexpectedly reverted")
                self._abort(db, intent, "PUBLISH_INTERRUPTED")
                return None
            version = self._persist_publication(db, intent)
            return self._complete(db, intent, version)

    def release_deleted_workspaces(self) -> int:
        """remove the workspaces of deleted repositories (global mode) and request a full reindex.

        Runs with the publisher locks and the workspace lock (held by the builder while it indexes), never next
        to a pending publish or quiescence request; when busy it does nothing and the worker retries. A
        workspace whose manifest names another repository is never touched. Returns the repositories released.
        """
        if self.repository_id:
            return 0
        for leftover in self.projects_root.glob(".released-*"):
            if leftover.is_dir() and not leftover.is_symlink():
                shutil.rmtree(leftover, ignore_errors=True)
        released = self._release_without_workspace()
        try:
            with self._session() as db:
                deleted = db.scalars(select(Repository).where(
                    Repository.deleted_at.is_not(None), Repository.workspace_released_at.is_(None),
                ).order_by(Repository.deleted_at, Repository.id).with_for_update(skip_locked=True)).all()
                if not deleted:
                    return released
                if db.scalar(select(WorkspacePublishIntent.id).where(WorkspacePublishIntent.status != "COMPLETED")) \
                        or (self.signal_dir / "quiesce-request").exists():
                    return released
                removed: list[Path] = []
                for repository in deleted:
                    if NAME_PATTERN.fullmatch(repository.project_name or ""):
                        active = self._path(repository.project_name)
                        if active.is_dir() and not active.is_symlink() and self._owned_by(active, repository.id):
                            target = self.projects_root / f".released-{repository.id}"
                            os.rename(active, target)
                            removed.append(target)
                    repository.workspace_released_at = utc_now()
                if removed:
                    self._signal(secrets.token_hex(16))
                db.commit()
        except WorkspacePublishBusy:
            return released
        for directory in removed:
            shutil.rmtree(directory, ignore_errors=True)
        for repository in deleted:
            event('workspace_released', repository_id=repository.id, state='DELETED')
        return released + len(deleted)

    def _release_without_workspace(self) -> int:
        """A deleted repository without a workspace (never synced, or already removed) has nothing to move: it is
        released under the publisher lock alone, even while the builder indexes (it holds only the workspace lock).
        Deletion fences every later publish of that repository, and a pending intent of it keeps the release."""
        try:
            with self._session(workspace_guard=False) as db:
                pending = set(db.scalars(select(WorkspacePublishIntent.repository_id).where(
                    WorkspacePublishIntent.status != "COMPLETED")).all())
                candidates = db.scalars(select(Repository).where(
                    Repository.deleted_at.is_not(None), Repository.workspace_released_at.is_(None),
                ).with_for_update(skip_locked=True)).all()
                released = [repository for repository in candidates if repository.id not in pending and not (
                    NAME_PATTERN.fullmatch(repository.project_name or "")
                    and os.path.lexists(self._path(repository.project_name)))]
                for repository in released:
                    repository.workspace_released_at = utc_now()
                db.commit()
        except WorkspacePublishBusy:
            return 0
        for repository in released:
            event('workspace_released', repository_id=repository.id, state='DELETED')
        return len(released)

    @staticmethod
    def _owned_by(path: Path, repository_id: str) -> bool:
        """The workspace belongs to the repository unless its publish manifest names another one."""
        manifest_path = path / MANIFEST_NAME
        if manifest_path.is_symlink() or not manifest_path.is_file() or manifest_path.stat().st_size > 4096:
            return not manifest_path.is_symlink()
        try:
            owner = json.loads(manifest_path.read_bytes()).get("repository_id")
        except (ValueError, AttributeError):
            return True
        return owner in (None, repository_id)

    def has_pending_notifications(self) -> bool:
        with Session(self.engine) as db:
            pending_outbox = db.scalar(
                select(ReindexOutbox.id).where(ReindexOutbox.status == "PENDING", *([ReindexOutbox.repository_id == self.repository_id] if self.repository_id else [])).limit(1)
            )
            pending_job = db.scalar(
                select(UpdateJob.id).where(UpdateJob.status == "REINDEX_REQUESTED", *([UpdateJob.repository_id == self.repository_id] if self.repository_id else [])).limit(1)
            )
            return pending_outbox is not None or pending_job is not None
