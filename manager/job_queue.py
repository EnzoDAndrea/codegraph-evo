# Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
from __future__ import annotations

import hashlib
import secrets
import threading
from dataclasses import dataclass
from datetime import datetime, timedelta, timezone

from sqlalchemy import select, update
from sqlalchemy.orm import Session

from .models import Repository, RepositoryRuntime, UpdateJob, RuntimeAdmissionSlot, utc_now
from .operations import registry, event


LEASED_JOB_STATES = ("RUNNING", "FETCHING", "CHECKING_OUT", "DEPLOYING", "CODE_UPDATED", "REINDEXING", "REINDEX_REQUESTED")
ACTIVE_QUEUE_STATES = ("QUEUED", "WAITING_RETRY", *LEASED_JOB_STATES)
CLAIMABLE_STATES = ("QUEUED", "WAITING_RETRY")
_SQLITE_CLAIM_LOCK = threading.Lock()


@dataclass(frozen=True)
class JobLease:
    job_id: str
    worker_id: str
    token: str
    expires_at: datetime
    attempt: int


def _as_utc(value: datetime) -> datetime:
    return value.replace(tzinfo=timezone.utc) if value.tzinfo is None else value


def claim_next_job(
    db: Session,
    worker_id: str,
    *,
    lease_seconds: int = 60,
    now: datetime | None = None,
) -> JobLease | None:
    if db.get_bind().dialect.name == "sqlite":
        with _SQLITE_CLAIM_LOCK:
            return _claim_next_job(db, worker_id, lease_seconds=lease_seconds, now=now)
    return _claim_next_job(db, worker_id, lease_seconds=lease_seconds, now=now)


def _claim_next_job(
    db: Session,
    worker_id: str,
    *,
    lease_seconds: int = 60,
    now: datetime | None = None,
) -> JobLease | None:
    if not worker_id or len(worker_id) > 128 or lease_seconds < 1:
        raise ValueError("Invalid worker lease parameters")
    current = now or utc_now()
    pending_repository_ids = db.scalars(
        select(UpdateJob.repository_id)
        .where(UpdateJob.repository_id.is_not(None), UpdateJob.status.in_(ACTIVE_QUEUE_STATES))
        .distinct()
        .order_by(UpdateJob.repository_id)
    ).all()
    from .repository_runtime import repository_mode, ready_repository, acquire_slot
    if repository_mode():
        runtimes = {row.repository_id: row for row in db.scalars(select(RepositoryRuntime).where(
            RepositoryRuntime.repository_id.in_(pending_repository_ids), RepositoryRuntime.state == "active")).all()}
        pending_repository_ids = sorted(runtimes, key=lambda value: (
            runtimes[value].git_last_admitted_at is not None,
            _as_utc(runtimes[value].git_last_admitted_at).timestamp() if runtimes[value].git_last_admitted_at else 0, value))

    for repository_id in pending_repository_ids:
        repository = db.scalar(
            select(Repository).where(Repository.id == repository_id).with_for_update(skip_locked=True)
        )
        if repository is None:
            continue
        if repository_mode() and not ready_repository(db, repository_id):
            continue
        head = db.scalar(
            select(UpdateJob)
            .where(UpdateJob.repository_id == repository_id, UpdateJob.status.in_(ACTIVE_QUEUE_STATES))
            .order_by(UpdateJob.queued_at, UpdateJob.id)
            .limit(1)
            .with_for_update(skip_locked=True)
        )
        if head is None:
            continue
        if head.status not in CLAIMABLE_STATES or _as_utc(head.available_at) > current:
            continue
        if head.attempt >= head.max_attempts:
            head.status = "FAILED"
            head.error_code = "RETRY_LIMIT_EXCEEDED"
            head.error_message = "Job exhausted its configured attempts"
            head.completed_at = current
            head.updated_at = current
            head.lease_owner = None
            head.lease_token_hash = None
            head.lease_expires_at = None
            head.heartbeat_at = None
            db.commit()
            registry.inc('update_jobs_failed_total', source=head.source)
            event('job_attempts_exhausted', correlation_id=head.correlation_id, job_id=head.id, state='FAILED')
            continue

        token = secrets.token_urlsafe(32)
        expires_at = current + timedelta(seconds=lease_seconds)
        head.status = "RUNNING"
        head.attempt += 1
        head.lease_owner = worker_id
        head.lease_token_hash = hashlib.sha256(token.encode("utf-8")).hexdigest()
        head.lease_expires_at = expires_at
        head.heartbeat_at = current
        head.worker_id = worker_id
        head.started_at = head.started_at or current
        head.updated_at = current
        if repository_mode() and acquire_slot(db, "git", head, 2) is None:
            db.rollback()
            return None
        if repository_mode():
            db.get(RepositoryRuntime,repository_id).git_last_admitted_at=current
        db.commit()
        return JobLease(head.id, worker_id, token, expires_at, head.attempt)

    db.rollback()
    return None


def heartbeat_job(
    db: Session,
    job_id: str,
    worker_id: str,
    token: str,
    *,
    lease_seconds: int = 60,
    now: datetime | None = None,
) -> bool:
    if not worker_id or not token or lease_seconds < 1:
        raise ValueError("Invalid worker lease parameters")
    current = now or utc_now()
    token_hash = hashlib.sha256(token.encode("utf-8")).hexdigest()
    result = db.execute(
        update(UpdateJob)
        .where(
            UpdateJob.id == job_id,
            UpdateJob.status.in_(LEASED_JOB_STATES),
            UpdateJob.lease_owner == worker_id,
            UpdateJob.lease_token_hash == token_hash,
            UpdateJob.lease_expires_at > current,
        )
        .values(
            heartbeat_at=current,
            lease_expires_at=current + timedelta(seconds=lease_seconds),
            updated_at=current,
        )
        .execution_options(synchronize_session=False)
    )
    if result.rowcount == 1:
        db.execute(update(RuntimeAdmissionSlot).where(
            RuntimeAdmissionSlot.kind == "git", RuntimeAdmissionSlot.job_id == job_id,
            RuntimeAdmissionSlot.owner == worker_id, RuntimeAdmissionSlot.token_hash == token_hash,
        ).values(heartbeat_at=current, lease_expires_at=current + timedelta(seconds=lease_seconds)))
    db.commit()
    return result.rowcount == 1
