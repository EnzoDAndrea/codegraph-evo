# Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
from __future__ import annotations

import asyncio
import fcntl
import hashlib
import json
import logging
import os
import secrets
import threading
from contextlib import nullcontext
from datetime import datetime, timedelta, timezone
from pathlib import Path

from pydantic import ValidationError
from sqlalchemy import case, delete, func, select, update
from sqlalchemy.exc import IntegrityError
from sqlalchemy.orm import Session

from .job_queue import JobLease, _as_utc
from .index_control import INDEX_MODELS, IndexControlError, read_index_operation, run_index_operation
from .models import IndexJob, IndexJobLog, IndexLatestTarget, ProjectVersion, Repository, UpdateJob, WorkspacePublishIntent, utc_now
from .index_latest import sync_latest_target, snapshots_match
from .schemas import IndexOperationAck, IndexOperationSnapshot, RepositoryOperationAck
from .repository_runtime import (current_repository, repository_mode, repository_scope, scoped_root,
                                 acquire_slot, release_slot, ready_repository)
from .models import RepositoryIndexTarget, RepositoryRuntime, RuntimeAdmissionSlot
from .workspace_publisher import MANIFEST_NAME, NAME_PATTERN
from .operations import event as diagnostic_event
from .worker_diagnostics import is_transient, log_worker_error


ACTIVE_INDEX_STATES = ("RUNNING", "RECONCILING")
SAFE_INDEX_CODES = frozenset({
    "INDEX_QUEUED", "INDEX_STARTED", "INDEX_BUSY", "INDEX_SENT", "INDEX_COMPLETE",
    "INDEX_FAILED", "INDEX_UNVERIFIABLE", "INDEX_RECONCILING", "INDEX_LEASE_EXPIRED",
    "INDEX_MCP_NOT_CONFIGURED", "INDEX_MCP_TIMEOUT", "INDEX_MCP_UNAVAILABLE",
    "INDEX_MCP_INVALID_RESPONSE", "INDEX_GRAPH_FAILED", "INDEX_EMBEDDING_FAILED",
    "INDEX_PERSISTENCE_FAILED", "INDEX_SNAPSHOT_MISMATCH",
    "INDEX_SUPERSEDED", "INDEX_INTERRUPTED_BY_PUBLICATION",
    # repository-scoped request without any published version (permanent, never sent to MCP).
    "INDEX_NO_PUBLISHED_VERSION",
    # error raised by the manager itself (not by MCP), transient (retried) or permanent.
    "INDEX_WORKER_FAILED", "INDEX_WORKER_FAILED_PERMANENT",
    # builder restarted (crash/OOM) during the operation, without any publication.
    "INDEX_BUILDER_INTERRUPTED",
})
RETRYABLE_INDEX_CODES = frozenset({"INDEX_MCP_TIMEOUT", "INDEX_MCP_UNAVAILABLE", "INDEX_BUSY", "INDEX_WORKER_FAILED"})
# terminal failures of automatic jobs on the same target revision.
AUTOMATIC_RETRY_LIMIT = 3
SAFE_PHASES = frozenset({"queue", "claim", "parsing", "embedding", "pruning", "persistence", "reconciliation"})
SAFE_EVENTS = frozenset({"queued", "started", "completed", "failed", "waiting", "sent", "unverifiable", "superseded", "interrupted"})
SAFE_COUNTS = frozenset({"files", "parsed", "skipped", "symbols", "vectors", "deleted", "generation"})
_SQLITE_INDEX_LOCK = threading.Lock()
_INDEX_ADVISORY_LOCK = 0x434742303230


def _token_hash(token: str) -> str:
    return hashlib.sha256(token.encode()).hexdigest()


def _log(db: Session, job: IndexJob, phase: str, event: str, code: str, *, counts=None, timestamp=None):
    sequence = (db.scalar(select(func.max(IndexJobLog.sequence)).where(IndexJobLog.job_id == job.id)) or 0) + 1
    db.add(IndexJobLog(job_id=job.id, sequence=sequence, attempt=job.attempt,
                       timestamp=timestamp or utc_now(), phase=phase, event=event, code=code,
                       counts=counts or {}))
    db.flush()
    # SafeFormatter intentionally suppresses ordinary dependency messages.
    # Only lifecycle changes are logged; reconciliation claims every2s are not.
    if event != 'waiting' and code != 'INDEX_RECONCILING':
        diagnostic_event('index_job_event', repository_id=job.repository_id,
                         job_id=job.id, operation_id=job.operation_id,
                         attempt=job.attempt, state=job.status, phase=phase,
                         transition=event, error_code=code, origin=job.origin,
                         target_revision=job.target_revision, worker_pid=os.getpid(),
                         **{key:value for key,value in (counts or {}).items()
                            if key in SAFE_COUNTS and type(value) is int})


def _clear_lease(job: IndexJob):
    job.lease_owner = None
    job.lease_token_hash = None
    job.lease_expires_at = None
    job.heartbeat_at = None


def _supersede(db: Session, job: IndexJob, revision: int):
    job.status = "SUPERSEDED"
    job.superseded_by_revision = revision
    job.error_code = "INDEX_SUPERSEDED"
    job.completed_at = utc_now()
    job.expires_at = job.completed_at + timedelta(days=90)
    if current_repository():
        release_slot(db, "builder", job)
    _clear_lease(job)
    _log(db, job, "reconciliation", "superseded", "INDEX_SUPERSEDED")


def _consume_retry(target, job: IndexJob):
    """one terminal failure of the automatic job on the current revision, with backoff."""
    target.retry_count += 1
    delay = (30, 120, 600)[min(target.retry_count - 1, 2)]
    target.available_at = utc_now() + timedelta(seconds=min(delay + secrets.randbelow(6), 900))
    if target.retry_count == AUTOMATIC_RETRY_LIMIT:
        diagnostic_event('index_automatic_retry_exhausted', repository_id=job.repository_id, job_id=job.id,
                         target_revision=target.revision, retry_count=target.retry_count,
                         error_code=job.error_code, worker_pid=os.getpid())


def _ensure_automatic_job(db: Session, target):
    pending = db.scalars(select(IndexJob).where(IndexJob.repository_id == current_repository(), IndexJob.origin == "automatic", IndexJob.status == "QUEUED")
                         .with_for_update()).all()
    for job in pending:
        if job.target_revision != target.revision or target.fulfilled_revision == target.revision:
            _supersede(db, job, target.revision)
    db.flush()
    if not target.snapshots or target.expected_model is None or target.fulfilled_revision == target.revision:
        return
    manual = db.scalar(select(IndexJob.id).where(
        IndexJob.repository_id == current_repository(), IndexJob.origin == "manual",
        IndexJob.mode == "rebuild",
        ((IndexJob.status == "QUEUED") | (
            IndexJob.status.in_(ACTIVE_INDEX_STATES) & (
                IndexJob.sent_at.is_(None) | (
                    (IndexJob.target_revision == target.revision) &
                    (IndexJob.expected_model == target.expected_model)))))).limit(1))
    if manual is not None:
        return
    current = db.get(IndexJob, target.job_id) if target.job_id else None
    if current is not None and current.target_revision == target.revision and current.status in (*ACTIVE_INDEX_STATES, "QUEUED"):
        return
    if _as_utc(target.available_at) > utc_now() or target.retry_count >= AUTOMATIC_RETRY_LIMIT:
        return
    now = utc_now()
    job = IndexJob(origin="automatic", mode="rebuild" if target.full_required else "incremental", scope="repository" if current_repository() else "global", repository_id=current_repository(), target_revision=target.revision,
                   idempotency_hash=hashlib.sha256(secrets.token_bytes(32)).hexdigest(),
                   request_fingerprint=target.fingerprint, expected_model=target.expected_model,
                   available_at=now, queued_at=now, expires_at=now + timedelta(days=90))
    db.add(job)
    db.flush()
    target.job_id = job.id
    _log(db, job, "queue", "queued", "INDEX_QUEUED")
    diagnostic_event('index_automatic_job_created', repository_id=job.repository_id,
                     job_id=job.id, target_revision=target.revision,
                     retry_count=target.retry_count, next_retry_at=target.available_at.isoformat(),
                     previous_job_id=current.id if current else None,
                     previous_state=current.status if current else None,
                     previous_error_code=current.error_code if current else None,
                     transition='terminal_retry' if current and current.target_revision==target.revision else 'new_target',
                     worker_pid=os.getpid())


def claim_index_job(db: Session, worker_id: str, *, lease_seconds=60, now=None) -> JobLease | None:
    if not worker_id or len(worker_id) > 128 or lease_seconds < 1:
        raise ValueError("Invalid index lease parameters")
    dialect = db.get_bind().dialect.name
    with _SQLITE_INDEX_LOCK if dialect == "sqlite" else nullcontext():
        if dialect == "postgresql" and not db.scalar(select(func.pg_try_advisory_xact_lock(_INDEX_ADVISORY_LOCK))):
            db.rollback()
            return None
        target = sync_latest_target(db)
        _ensure_automatic_job(db, target)
        current = now or utc_now()
        active = db.scalar(select(IndexJob).where(IndexJob.repository_id == current_repository(), IndexJob.status.in_(ACTIVE_INDEX_STATES))
                           .with_for_update(skip_locked=True))
        if active is not None:
            if ((active.lease_expires_at is not None and _as_utc(active.lease_expires_at) > current)
                    or _as_utc(active.available_at) > current):
                db.commit()
                return None
            if active.sent_at is None:
                active.status = "FAILED" if active.attempt >= active.max_attempts else "QUEUED"
                active.error_code = "INDEX_LEASE_EXPIRED"
                active.completed_at = current if active.status == "FAILED" else None
                active.available_at = current + timedelta(seconds=min(2 ** active.attempt, 60))
                if current_repository():
                    release_slot(db, "builder", active)
                _clear_lease(active)
                _log(db, active, "claim", "failed" if active.status == "FAILED" else "waiting", "INDEX_LEASE_EXPIRED")
                db.commit()
                return None
            active.status = "RECONCILING"
            job = active
        else:
            job = db.scalar(select(IndexJob).where(IndexJob.repository_id == current_repository(), IndexJob.status == "QUEUED")
                            .order_by(case((IndexJob.origin == "manual", 0), else_=1), IndexJob.queued_at, IndexJob.id)
                            .limit(1).with_for_update(skip_locked=True))
            if job is None or _as_utc(job.available_at) > current:
                db.commit()
                return None
            if job.attempt >= job.max_attempts:
                job.status = "FAILED"
                job.completed_at = current
                job.error_code = "INDEX_FAILED"
                _log(db, job, "claim", "failed", "INDEX_FAILED")
                db.commit()
                return None
            if job.mode == "rebuild":
                target.full_required = True
                target.fulfilled_revision = None
            elif target.full_required:
                job.mode = "rebuild"
                target.fulfilled_revision = None
            if current_repository():
                # Check the installation slot before creating another writer.
                slot = acquire_slot(db, "builder", job, int(os.getenv("MAX_ACTIVE_BUILDERS", "1")))
                if slot is None:
                    db.commit()
                    return None
                target.fencing_epoch += 1
                job.fencing_epoch = target.fencing_epoch
                target.last_admitted_at = current
            job.status = "RUNNING"
            job.attempt += 1
            job.started_at = job.started_at or current
        token = secrets.token_urlsafe(32)
        expiry = current + timedelta(seconds=lease_seconds)
        job.lease_owner = worker_id
        job.lease_token_hash = _token_hash(token)
        job.lease_expires_at = expiry
        job.heartbeat_at = current
        if current_repository():
            acquire_slot(db, "builder", job, int(os.getenv("MAX_ACTIVE_BUILDERS", "1")))
        _log(db, job, "reconciliation" if job.status == "RECONCILING" else "claim", "started",
             "INDEX_RECONCILING" if job.status == "RECONCILING" else "INDEX_STARTED")
        try:
            db.commit()
        except IntegrityError:
            db.rollback()
            return None
        return JobLease(job.id, worker_id, token, expiry, job.attempt)


def _leased_job(db: Session, lease: JobLease, now=None) -> IndexJob | None:
    return db.scalar(select(IndexJob).where(
        IndexJob.id == lease.job_id, IndexJob.status.in_(ACTIVE_INDEX_STATES),
        IndexJob.attempt == lease.attempt, IndexJob.lease_owner == lease.worker_id,
        IndexJob.lease_token_hash == _token_hash(lease.token), IndexJob.lease_expires_at > (now or utc_now()),
    ).with_for_update())


def heartbeat_index_job(db: Session, lease: JobLease, *, lease_seconds=60, now=None) -> bool:
    current = now or utc_now()
    result = db.execute(update(IndexJob).where(
        IndexJob.id == lease.job_id, IndexJob.status.in_(ACTIVE_INDEX_STATES),
        IndexJob.attempt == lease.attempt, IndexJob.lease_owner == lease.worker_id,
        IndexJob.lease_token_hash == _token_hash(lease.token), IndexJob.lease_expires_at > current,
    ).values(heartbeat_at=current, lease_expires_at=current + timedelta(seconds=lease_seconds)))
    if result.rowcount == 1:
        db.execute(update(RuntimeAdmissionSlot).where(RuntimeAdmissionSlot.kind == "builder",
                   RuntimeAdmissionSlot.job_id == lease.job_id, RuntimeAdmissionSlot.token_hash == _token_hash(lease.token))
                   .values(heartbeat_at=current, lease_expires_at=current + timedelta(seconds=lease_seconds)))
    db.commit()
    return result.rowcount == 1


def prepare_index_request(db: Session, lease: JobLease, model: str, snapshots: list) -> bool:
    if model not in INDEX_MODELS:
        raise ValueError("Invalid index model")
    normalized = [IndexOperationSnapshot.model_validate(item).model_dump(mode="json", by_alias=True) for item in snapshots]
    normalized.sort(key=lambda item: item["repositoryId"])
    if len({item["repositoryId"] for item in normalized}) != len(normalized):
        raise ValueError("Duplicate index snapshot")
    target = sync_latest_target(db)
    job = _leased_job(db, lease)
    if job is None or job.sent_at is not None or job.status != "RUNNING":
        db.rollback()
        return False
    if job.repository_id and not normalized:
        # / E-18: nothing to index yet; permanent, classified and never reported as an MCP outage.
        db.rollback()
        raise IndexControlError("INDEX_NO_PUBLISHED_VERSION")
    if job.repository_id and (len(normalized) != 1 or normalized[0]["repositoryId"] != job.repository_id):
        db.rollback()
        raise IndexControlError("INDEX_SNAPSHOT_MISMATCH")
    if job.origin == "automatic" and (job.target_revision != target.revision or not snapshots_match(target, normalized, model)):
        _supersede(db, job, target.revision)
        db.commit()
        return False
    if target.full_required:
        job.mode = "rebuild"
    job.expected_model = model
    job.target_revision = target.revision
    job.request_snapshots = normalized
    db.commit()
    return True


def mark_index_sent(db: Session, lease: JobLease) -> bool:
    target = sync_latest_target(db)
    job = _leased_job(db, lease)
    if (job is None or job.status != "RUNNING" or job.sent_at is not None
            or job.expected_model is None or job.request_snapshots is None):
        db.rollback()
        return False
    if job.origin == "automatic" and (job.target_revision != target.revision
                                      or not snapshots_match(target, job.request_snapshots, job.expected_model)):
        _supersede(db, job, target.revision)
        db.commit()
        return False
    if db.scalar(select(WorkspacePublishIntent.id).where(WorkspacePublishIntent.status != "COMPLETED", *([WorkspacePublishIntent.repository_id == current_repository()] if current_repository() else [])).limit(1)):
        db.rollback()
        return False
    job.sent_at = utc_now()
    _log(db, job, "claim", "sent", "INDEX_SENT")
    db.commit()
    return True


def validated_ack(job: IndexJob, payload: dict | None) -> IndexOperationAck | None:
    if job.expected_model is None or job.request_snapshots is None or payload is None:
        return None
    try:
        ack = (RepositoryOperationAck if job.scope == "repository" else IndexOperationAck).model_validate(payload)
    except ValidationError:
        return None
    if (str(ack.operation_id) != job.operation_id or ack.attempt != job.attempt
            or ack.scope != job.scope or ack.model != job.expected_model
            or ack.model_dump(mode="json", by_alias=True)["snapshots"] != job.request_snapshots
            or ack.graph != "complete" or ack.persistence != "complete"
            or ack.embedding != ("not_required" if job.expected_model == "graph-only" else "complete")):
        return None
    if job.scope == "repository" and (str(ack.repository_id) != job.repository_id
            or ack.fencing_epoch != job.fencing_epoch or ack.target_revision != job.target_revision
            or len(ack.snapshots) != 1 or str(ack.snapshots[0].repository_id) != job.repository_id):
        return None
    return ack


def reconcile_sent_operation(job: IndexJob, journal: dict) -> str:
    if journal.get("operationId") != job.operation_id:
        return "RECONCILING"
    request_matches = (
        type(journal.get("attempt")) is int and journal["attempt"] == job.attempt
        and journal.get("scope") == job.scope and journal.get("mode") == job.mode
        and (job.scope != "repository" or (journal.get("repositoryId") == job.repository_id
             and journal.get("fencingEpoch") == job.fencing_epoch and journal.get("targetRevision") == job.target_revision))
        and job.expected_model is not None and journal.get("expectedModel") == job.expected_model
        and job.request_snapshots is not None and journal.get("snapshots") == job.request_snapshots
    )
    if request_matches:
        if journal.get("status") == "interrupted" and journal.get("ack") is None:
            return "UNVERIFIABLE" if journal.get("guardAvailable") is True else "RECONCILING"
        if journal.get("status") == "complete" and validated_ack(job, journal.get("ack")) is not None:
            return "SUCCESS"
        if journal.get("status") == "failed" and journal.get("ack") is None:
            return "FAILED"
    if journal.get("ownerAlive") is False and journal.get("guardAvailable") is True:
        return "UNVERIFIABLE"
    return "RECONCILING"


def cleanup_index_jobs(db: Session, *, now=None) -> int:
    expired = select(IndexJob.id).where(IndexJob.status.in_(("SUCCESS", "FAILED", "UNVERIFIABLE", "SUPERSEDED")),
                                       IndexJob.expires_at <= (now or utc_now()))
    db.execute(delete(IndexJobLog).where(IndexJobLog.job_id.in_(expired)))
    result = db.execute(delete(IndexJob).where(IndexJob.id.in_(expired)))
    db.commit()
    return result.rowcount


class IndexWorker:
    def __init__(self, engine, projects_root: Path, *, worker_id: str, lease_seconds=60,
                 heartbeat_seconds=15, mutation_runner=run_index_operation, journal_reader=read_index_operation):
        if lease_seconds < 3 or not 0 < heartbeat_seconds < lease_seconds:
            raise ValueError("Invalid index heartbeat configuration")
        self.engine = engine
        self.projects_root = projects_root.resolve()
        self.worker_id = worker_id
        self.lease_seconds = lease_seconds
        self.heartbeat_seconds = heartbeat_seconds
        self.mutation_runner = mutation_runner
        self.journal_reader = journal_reader
        self._last_diagnostic = None
        self._phase = "claim"
        self._local_error = None

    def _snapshots(self, lease: JobLease) -> list:
        try:
            root = scoped_root(self.projects_root)
            root.mkdir(parents=True, exist_ok=True)
            descriptor = os.open(root / ".publish.lock", os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW, 0o600)
            with os.fdopen(descriptor, "rb") as guard:
                fcntl.flock(guard.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
                with Session(self.engine) as db:
                    rows = db.execute(select(Repository, ProjectVersion).join(
                        ProjectVersion, ProjectVersion.repository_id == Repository.id,
                    ).where(Repository.deleted_at.is_(None), *([Repository.id == current_repository()] if current_repository() else [])).order_by(Repository.id, ProjectVersion.generation.desc())).all()
                snapshots = []
                seen = set()
                for repository, version in rows:
                    if repository.id in seen:
                        continue
                    seen.add(repository.id)
                    if not NAME_PATTERN.fullmatch(repository.project_name):
                        raise IndexControlError("INDEX_SNAPSHOT_MISMATCH")
                    project = root / repository.project_name
                    manifest_path = project / MANIFEST_NAME
                    if project.is_symlink() or manifest_path.is_symlink():
                        raise IndexControlError("INDEX_SNAPSHOT_MISMATCH")
                    manifest_descriptor = os.open(manifest_path, os.O_RDONLY | os.O_NOFOLLOW)
                    with os.fdopen(manifest_descriptor, "rb") as manifest_file:
                        content = manifest_file.read(4097)
                    if len(content) > 4096 or hashlib.sha256(content).hexdigest() != version.manifest_digest:
                        raise IndexControlError("INDEX_SNAPSHOT_MISMATCH")
                    manifest = json.loads(content)
                    if not isinstance(manifest, dict):
                        raise IndexControlError("INDEX_SNAPSHOT_MISMATCH")
                    if (manifest.get("repository_id"), manifest.get("job_id"), manifest.get("generation"), manifest.get("commit_sha")) != (
                        repository.id, version.job_id, version.generation, version.commit_sha,
                    ):
                        raise IndexControlError("INDEX_SNAPSHOT_MISMATCH")
                    snapshots.append(IndexOperationSnapshot(
                        repository_id=repository.id, job_id=version.job_id, publish_generation=version.generation,
                        commit_sha=version.commit_sha, tree_digest=manifest["tree_digest"],
                    ).model_dump(mode="json", by_alias=True))
                return snapshots
        except BlockingIOError:
            raise IndexControlError("INDEX_BUSY") from None
        except (OSError, ValueError, KeyError, TypeError):
            raise IndexControlError("INDEX_SNAPSHOT_MISMATCH") from None

    def _heartbeat(self, lease: JobLease, stop: threading.Event, lost: threading.Event):
        while not stop.wait(self.heartbeat_seconds):
            try:
                with Session(self.engine) as db:
                    alive = heartbeat_index_job(db, lease, lease_seconds=self.lease_seconds)
                if not alive:
                    diagnostic_event('index_worker_lease_lost', job_id=lease.job_id,
                                     transition='heartbeat_rejected', worker_pid=os.getpid())
                    lost.set()
                    return
            except Exception as error:
                diagnostic_event('index_worker_lease_lost', job_id=lease.job_id,
                                 transition='heartbeat_error', error_kind=type(error).__name__,
                                 worker_pid=os.getpid())
                log_worker_error(error, component="index_worker", phase="heartbeat", job_id=lease.job_id,
                                 attempt=lease.attempt, transition="heartbeat_error")
                lost.set()
                return

    def _send(self, lease: JobLease, lost: threading.Event) -> bool:
        if lost.is_set():
            return False
        try:
            with Session(self.engine) as db:
                return mark_index_sent(db, lease)
        except Exception as error:  # noqa: BLE001 - re-raised as a classified local error by run_once
            # Raised inside the MCP client this would become INDEX_MCP_UNAVAILABLE: keep it as a local error.
            self._local_error = (error, "send")
            return False

    def _job_identity(self, lease: JobLease) -> dict:
        """The indexed publication's correlation ID, else the job's operation ID."""
        identity = {"job_id": lease.job_id, "attempt": lease.attempt}
        try:
            with Session(self.engine) as db:
                job = db.get(IndexJob, lease.job_id)
                if job is None:
                    return identity
                identity.update(operation_id=job.operation_id, repository_id=job.repository_id,
                                origin=job.origin, mode=job.mode)
                snapshots = job.request_snapshots or []
                update_job = snapshots[0].get("jobId") if len(snapshots) == 1 and isinstance(snapshots[0], dict) else None
                if update_job is None and job.repository_id:
                    update_job = db.scalar(select(ProjectVersion.job_id).where(
                        ProjectVersion.repository_id == job.repository_id,
                    ).order_by(ProjectVersion.generation.desc()).limit(1))
                correlation = db.scalar(select(UpdateJob.correlation_id).where(UpdateJob.id == update_job)) if update_job else None
                identity["correlation_id"] = correlation or job.operation_id
        except Exception:  # noqa: BLE001,S110 - best effort: the database may be the failing component
            pass
        return identity

    def _unexpected_failure(self, lease: JobLease, error: BaseException, phase: str):
        """an error raised by the manager, not by MCP: log it and classify transient/permanent."""
        code = "INDEX_WORKER_FAILED" if is_transient(error) else "INDEX_WORKER_FAILED_PERMANENT"
        log_worker_error(error, component="index_worker", phase=phase, error_code=code, **self._job_identity(lease))
        self._failure(lease, code)

    def _failure(self, lease: JobLease, code: str):
        with Session(self.engine) as db:
            target = sync_latest_target(db)
            job = _leased_job(db, lease)
            if job is None:
                db.rollback()
                return
            previous_state, previous_error = job.status, job.error_code
            code = code if code in SAFE_INDEX_CODES else "INDEX_MCP_UNAVAILABLE"
            if job.sent_at is not None:
                job.status = "RECONCILING"
                job.available_at = utc_now() + timedelta(seconds=2)
            elif code == "INDEX_BUSY" and db.scalar(select(WorkspacePublishIntent.id).where(
                    WorkspacePublishIntent.status != "COMPLETED",
                    *([WorkspacePublishIntent.repository_id == current_repository()] if current_repository() else [])).limit(1)):
                # the builder is paused for a workspace publication; waiting does not consume an attempt.
                # Once published, the new target revision supersedes this queued automatic job (never FAILED).
                job.status = "QUEUED"
                job.attempt = max(0, job.attempt - 1)
                job.available_at = utc_now() + timedelta(seconds=5)
            elif code in RETRYABLE_INDEX_CODES and job.attempt < job.max_attempts:
                job.status = "QUEUED"
                job.available_at = utc_now() + timedelta(seconds=min(2 ** job.attempt, 60))
            else:
                job.status = "FAILED"
                job.completed_at = utc_now()
                job.expires_at = job.completed_at + timedelta(days=90)
            job.error_code = code
            if job.status == "FAILED" and job.origin == "automatic" and job.target_revision == target.revision:
                _consume_retry(target, job)
            if current_repository() and job.sent_at is None:
                release_slot(db, "builder", job)
            if (job.status, code) != (previous_state, previous_error):
                diagnostic_event('index_job_error', repository_id=job.repository_id,
                                 job_id=job.id, operation_id=job.operation_id,
                                 attempt=job.attempt, previous_state=previous_state,
                                 state=job.status, error_code=code,
                                 retry_count=target.retry_count, next_retry_at=target.available_at.isoformat(),
                                 worker_pid=os.getpid())
            _log(db, job, "reconciliation" if job.sent_at else "claim",
                 "failed" if job.status == "FAILED" else "waiting", code)
            _clear_lease(job)
            db.commit()

    def _finish(self, lease: JobLease, journal: dict):
        with Session(self.engine) as db:
            target = sync_latest_target(db)
            job = _leased_job(db, lease)
            if job is None:
                db.rollback()
                return
            state = reconcile_sent_operation(job, journal)
            expected = {'operationId':job.operation_id, 'attempt':job.attempt,
                        'scope':job.scope, 'mode':job.mode,
                        'expectedModel':job.expected_model, 'snapshots':job.request_snapshots}
            if job.scope == 'repository':
                expected.update(repositoryId=job.repository_id, fencingEpoch=job.fencing_epoch,
                                targetRevision=job.target_revision)
            mismatches = tuple(key for key,value in expected.items() if journal.get(key)!=value)
            native_status = journal.get('status') if journal.get('status') in ('running','complete','failed','interrupted','not_found') else 'unknown'
            diagnostic_key = (job.id,job.attempt,state,native_status,mismatches,bool(journal.get('ack')))
            if diagnostic_key != self._last_diagnostic:
                diagnostic_event('index_reconciliation_state', repository_id=job.repository_id,
                                 job_id=job.id, operation_id=job.operation_id, attempt=job.attempt,
                                 state=state, native_status=native_status, ack_present=bool(journal.get('ack')),
                                 mismatch_fields=','.join(mismatches),
                                 transition='journal_identity_mismatch' if mismatches else (
                                     'waiting_native_terminal' if native_status=='running' else
                                     'terminal_ack_not_accepted' if state=='RECONCILING' else 'terminal_result'),
                                 worker_pid=os.getpid())
                self._last_diagnostic = diagnostic_key
            matches = (journal.get("operationId") == job.operation_id and journal.get("attempt") == job.attempt
                       and journal.get("scope") == job.scope and journal.get("mode") == job.mode
        and (job.scope != "repository" or (journal.get("repositoryId") == job.repository_id
             and journal.get("fencingEpoch") == job.fencing_epoch and journal.get("targetRevision") == job.target_revision))
                       and journal.get("expectedModel") == job.expected_model and journal.get("snapshots") == job.request_snapshots)
            if matches and isinstance(journal.get("events"), list):
                for entry in journal["events"]:
                    if not isinstance(entry, dict) or type(entry.get("sequence")) is not int:
                        break
                    sequence = entry["sequence"]
                    if sequence <= job.last_engine_sequence:
                        continue
                    if (sequence != job.last_engine_sequence + 1 or type(entry.get("attempt")) is not int
                            or entry["attempt"] != job.attempt):
                        break
                    phase = entry.get("phase")
                    event = entry.get("event")
                    code = entry.get("code")
                    phase = phase if isinstance(phase, str) and phase in SAFE_PHASES else "reconciliation"
                    event = event if isinstance(event, str) and event in SAFE_EVENTS else "waiting"
                    code = code if isinstance(code, str) and code in SAFE_INDEX_CODES else "INDEX_FAILED"
                    counts = entry.get("counts")
                    counts = {key: value for key, value in counts.items()
                              if key in SAFE_COUNTS and type(value) is int and 0 <= value <= 2**63 - 1} if isinstance(counts, dict) else {}
                    timestamp = utc_now()
                    try:
                        if type(entry.get("timestampUnix")) is int:
                            timestamp = datetime.fromtimestamp(entry["timestampUnix"], timezone.utc)
                    except (ValueError, OverflowError, OSError):
                        pass
                    _log(db, job, phase, event, code, counts=counts, timestamp=timestamp)
                    job.last_engine_sequence = sequence
            interrupted = matches and journal.get("status") == "interrupted" and state == "UNVERIFIABLE"
            # "interrupted" is a publication only with a newer revision, a pending publish
            # intent or an explicit quiesce code; otherwise the builder restarted (crash/OOM) and the job failed.
            events = journal.get("events") if isinstance(journal.get("events"), list) else []
            published = interrupted and (
                job.target_revision != target.revision
                or any(isinstance(entry, dict) and entry.get("code") == "INDEX_INTERRUPTED_BY_PUBLICATION" for entry in events)
                or db.scalar(select(WorkspacePublishIntent.id).where(
                    WorkspacePublishIntent.status != "COMPLETED",
                    *([WorkspacePublishIntent.repository_id == current_repository()] if current_repository() else [])).limit(1)) is not None)
            crashed = interrupted and not published
            if crashed:
                state = "FAILED"
            superseded = job.origin == "automatic" and state != "RECONCILING" and (
                job.target_revision != target.revision or published)
            if superseded:
                _supersede(db, job, target.revision)
                if target.job_id == job.id:
                    target.job_id = None
                db.commit()
                return
            job.status = state
            job.error_code = {"SUCCESS": None, "FAILED": "INDEX_FAILED", "UNVERIFIABLE": "INDEX_UNVERIFIABLE",
                              "RECONCILING": "INDEX_RECONCILING"}[state]
            if published:
                job.error_code = "INDEX_INTERRUPTED_BY_PUBLICATION"
            elif crashed:
                job.error_code = "INDEX_BUILDER_INTERRUPTED"
            if state == "SUCCESS":
                job.ack = validated_ack(job, journal.get("ack")).model_dump(mode="json", by_alias=True)
                if snapshots_match(target, job.request_snapshots, job.expected_model):
                    pending_publish = db.scalar(select(WorkspacePublishIntent.id).where(
                        WorkspacePublishIntent.status != "COMPLETED", *([WorkspacePublishIntent.repository_id == current_repository()] if current_repository() else [])).limit(1))
                    if not target.full_required or (job.mode == "rebuild" and pending_publish is None):
                        target.fulfilled_revision = target.revision
                        target.retry_count = 0
                        if job.mode == "rebuild":
                            target.full_required = False
                            target.baseline_model = job.expected_model
            if state == "RECONCILING":
                job.available_at = utc_now() + timedelta(seconds=2)
            else:
                job.completed_at = utc_now()
                job.expires_at = job.completed_at + timedelta(days=90)
                if job.origin == "automatic" and state != "SUCCESS" and job.target_revision == target.revision:
                    _consume_retry(target, job)
            _log(db, job, "reconciliation", "waiting" if state == "RECONCILING" else (
                "completed" if state == "SUCCESS" else "unverifiable" if state == "UNVERIFIABLE" else "failed"),
                job.error_code or "INDEX_COMPLETE")
            if current_repository() and state != "RECONCILING":
                release_slot(db, "builder", job)
            _clear_lease(job)
            db.commit()

    async def _await_mutation(self, lease: JobLease, arguments: dict, lost: threading.Event):
        request = asyncio.create_task(self.mutation_runner(arguments, lambda: self._send(lease, lost)))
        try:
            while True:
                done, _ = await asyncio.wait({request}, timeout=2)
                if done:
                    return request.result()
                with Session(self.engine) as db:
                    job = db.get(IndexJob, lease.job_id)
                    target = db.get(RepositoryIndexTarget, current_repository()) if current_repository() else db.get(IndexLatestTarget, 1)
                    outdated = (job is not None and job.sent_at is not None and target is not None
                                and not snapshots_match(target, job.request_snapshots, job.expected_model))
                if not outdated:
                    continue
                try:
                    journal = await self.journal_reader(arguments["operationId"])
                except IndexControlError:
                    continue
                with Session(self.engine) as db:
                    job = db.get(IndexJob, lease.job_id)
                    terminal = (job is not None and journal.get("guardAvailable") is True
                                and reconcile_sent_operation(job, journal) != "RECONCILING")
                if terminal:
                    return journal
        finally:
            if not request.done():
                request.cancel()
            await asyncio.gather(request, return_exceptions=True)

    async def _process(self, lease: JobLease, lost: threading.Event):
        with Session(self.engine) as db:
            job = db.get(IndexJob, lease.job_id)
            recovering = job.sent_at is not None
            operation_id = job.operation_id
        if recovering:
            self._phase = "journal"
            journal = await self.journal_reader(operation_id)
        else:
            model = os.getenv("CODEGRAPH_EXPECTED_MODEL", "")
            if model not in INDEX_MODELS:
                raise IndexControlError("INDEX_MCP_NOT_CONFIGURED")
            self._phase = "snapshot"
            snapshots = self._snapshots(lease)
            self._phase = "prepare"
            with Session(self.engine) as db:
                if not prepare_index_request(db, lease, model, snapshots):
                    raise IndexControlError("INDEX_LEASE_EXPIRED")
                job = db.get(IndexJob, lease.job_id)
                arguments = {"operationId": operation_id, "attempt": job.attempt, "scope": job.scope,
                             "force": job.mode == "rebuild", "expectedModel": job.expected_model,
                             "snapshots": job.request_snapshots, "targetRevision": job.target_revision}
                if job.recompute_embeddings and job.mode == "rebuild":
                    arguments["recomputeEmbeddings"] = True
            if current_repository():
                arguments.update(schemaVersion=2, repositoryId=current_repository(), fencingEpoch=job.fencing_epoch)
            self._phase = "mutation"
            journal = await self._await_mutation(lease, arguments, lost)
        self._phase = "finish"
        self._finish(lease, journal)

    def run_once(self) -> bool:
        with Session(self.engine) as db:
            from .repository_runtime import preflight_runtime_mode
            preflight_runtime_mode(db)
            db.commit()
            cleanup_index_jobs(db)
            lease = claim_repository_index_job(db, self.worker_id, lease_seconds=self.lease_seconds) if repository_mode() else claim_index_job(db, self.worker_id, lease_seconds=self.lease_seconds)
        if lease is None:
            return False
        stop = threading.Event()
        lost = threading.Event()
        heartbeat = threading.Thread(target=self._heartbeat, args=(lease, stop, lost), daemon=True)
        heartbeat.start()
        value = None
        self._phase, self._local_error = "claim", None
        try:
            with Session(self.engine) as db:
                value = db.get(IndexJob, lease.job_id).repository_id
            with repository_scope(value) if value else nullcontext():
                asyncio.run(self._process(lease, lost))
        except IndexControlError as error:
            with repository_scope(value) if value else nullcontext():
                if self._local_error is not None:
                    self._unexpected_failure(lease, *self._local_error)
                else:
                    self._failure(lease, error.code)
        except Exception as error:
            # MCP failures always arrive as IndexControlError (index_control._call_tool);
            # anything else comes from the manager and must not be reported as INDEX_MCP_UNAVAILABLE.
            with repository_scope(value) if value else nullcontext():
                self._unexpected_failure(lease, error, self._phase)
        finally:
            stop.set()
            heartbeat.join()
        return True

    def run_forever(self, stop: threading.Event):
        while not stop.is_set():
            try:
                worked = self.run_once()
            except Exception as error:
                diagnostic_event("index_worker_iteration_failed", error_kind=type(error).__name__,
                                 repository_id=current_repository(), worker_pid=os.getpid())
                log_worker_error(error, component="index_worker", phase="iteration",
                                 transition="iteration_deferred")
                worked = False
            if not worked:
                stop.wait(2)


def claim_repository_index_job(db, worker_id, *, lease_seconds=60):
    # Reconcile the operation holding admission before considering another UUID.
    occupied = db.scalars(select(RuntimeAdmissionSlot.job_id).where(
        RuntimeAdmissionSlot.kind == "builder", RuntimeAdmissionSlot.job_id.is_not(None))).all()
    for job_id in occupied:
        job = db.get(IndexJob, job_id)
        if job and job.status in ACTIVE_INDEX_STATES:
            with repository_scope(job.repository_id):
                lease = claim_index_job(db, worker_id, lease_seconds=lease_seconds)
            if lease:
                return lease
    ids = db.scalars(select(RepositoryRuntime.repository_id).outerjoin(RepositoryIndexTarget,
        RepositoryIndexTarget.repository_id == RepositoryRuntime.repository_id)
        .where(RepositoryRuntime.state == "active")
        .order_by(RepositoryIndexTarget.last_admitted_at.asc().nullsfirst(), RepositoryRuntime.repository_id)).all()
    for value in ids:
        with repository_scope(value):
            lease = claim_index_job(db, worker_id, lease_seconds=lease_seconds)
        if lease:
            return lease
    return None
