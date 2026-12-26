# Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
from __future__ import annotations

import base64
import hashlib
import os
import re
from datetime import datetime, timedelta, timezone

import aiohttp
from fastapi import APIRouter, Depends, Header, HTTPException, Query, Request, status
from sqlalchemy import and_, delete, func, or_, select
from sqlalchemy.exc import IntegrityError
from sqlalchemy.orm import Session

from .operations import retention_days, dedupe_days, event, registry
from .admin_api import AdminContext, _audit, _find_repository, require_admin, require_csrf
from .credential_key_check import verify_or_initialize_key_check
from .credentials import CredentialConfigurationError, CredentialEncryptionService, CredentialIntegrityError
from .database import get_db
from .job_indexing import NOT_APPLICABLE, derive_page as derive_job_indexing_page, display_status as job_display_status
from .models import AdminIdempotencyRequest, IndexJob, ProjectVersion, Repository, UpdateJob, WebhookEvent, new_id, utc_now
from .provider_api import ProviderRequestError
from .webhook_api import _provider_for, _provider_token
from .schemas import (
    EventPageResponse,
    EventResponse,
    JobLogEntryResponse,
    JobLogPageResponse,
    JobPageResponse,
    JobResponse,
    OperationsSummaryResponse,
    RuntimeSettingsResponse,
    ServiceStatusResponse,
    VersionPageResponse,
    VersionResponse,
    RollbackRequest,
)


router = APIRouter(prefix="/api/v1", tags=["Admin Views"])
SAFE_JOB_ERRORS = {
    "BRANCH_NOT_ALLOWED": "The configured branch could not be checked out.",
    "COMMIT_SHA_INVALID": "The requested commit is invalid.",
    "COMMIT_SHA_MISMATCH": "The fetched commit did not match the requested commit.",
    "GIT_FETCH_FAILED": "Git fetch failed; retry may succeed.",
    "GIT_REDIRECT_NOT_FOLLOWED": "The repository URL redirects and redirects are not followed; register the final URL (for GitLab, add .git).",
    "PUBLIC_REPOSITORY_UNAVAILABLE": "Repository is not publicly accessible.",
    "PROVIDER_RATE_LIMITED": "GitHub rate limit reached; retry is delayed.",
    "PROVIDER_PERMISSION_DENIED": "GitHub denied this request.",
    "PROVIDER_UNAVAILABLE": "GitHub is temporarily unavailable.",
    "PROVIDER_RESPONSE_INVALID": "GitHub response is invalid.",
    "PROVIDER_CREDENTIAL_REQUIRED": "A provider credential is required.",
    "PROVIDER_CREDENTIAL_INVALID": "The provider credential could not be used.",
    "PROVIDER_HOST_NOT_ALLOWED": "The provider host is not allowed.",
    "REPOSITORY_DISABLED": "The repository is disabled.",
    "REPOSITORY_DELETED": "The repository was deleted; the job was cancelled.",
    "UPLOAD_PAYLOAD_INVALID": "The uploaded archive is no longer available or invalid.",
    "WORKER_FAILED": "The worker failed; retry may succeed.",
    "WORKER_FAILED_PERMANENT": "The worker failed with a non-retryable error; see the worker log for this correlation ID.",
    "WORKSPACE_LIMIT_EXCEEDED": "The repository exceeds the workspace size or file limits.",
    "WORKER_LEASE_EXPIRED": "The worker lease expired; retry may succeed.",
}
TERMINAL_JOB_STATES = {"SUCCESS", "FAILED", "CANCELLED"}


def _api_error(status_code: int, code: str, message: str, headers: dict[str, str] | None = None) -> HTTPException:
    return HTTPException(status_code, detail={"code": code, "message": message}, headers=headers)


def _idempotency_digest(context: AdminContext, operation: str, key: str) -> str:
    if not 16 <= len(key) <= 128:
        raise _api_error(status.HTTP_422_UNPROCESSABLE_CONTENT, "IDEMPOTENCY_KEY_INVALID", "Invalid idempotency key")
    return hashlib.sha256(f"{context.user.id}:{operation}:{key}".encode("utf-8")).hexdigest()


def _request_fingerprint(operation: str, resource_id: str) -> str:
    return hashlib.sha256(f"{operation}:{resource_id}".encode("utf-8")).hexdigest()


def _existing_idempotent_job(
    db: Session, idempotency_hash: str, fingerprint: str,
) -> UpdateJob | None:
    record = db.get(AdminIdempotencyRequest, idempotency_hash)
    if record is None:
        return None
    expires_at = record.expires_at
    if expires_at.tzinfo is None:
        expires_at = expires_at.replace(tzinfo=timezone.utc)
    if expires_at <= utc_now():
        db.delete(record)
        db.flush()
        return None
    if record.request_fingerprint != fingerprint:
        raise _api_error(status.HTTP_409_CONFLICT, "IDEMPOTENCY_KEY_REUSED", "Idempotency key was used for another request")
    job = db.get(UpdateJob, record.resource_id)
    if job is None:
        raise _api_error(status.HTTP_409_CONFLICT, "IDEMPOTENCY_RESULT_EXPIRED", "Idempotent result is no longer available")
    return job


def _store_idempotency(
    db: Session, idempotency_hash: str, fingerprint: str, resource_id: str, now: datetime,
) -> None:
    db.execute(delete(AdminIdempotencyRequest).where(AdminIdempotencyRequest.expires_at <= now))
    db.add(AdminIdempotencyRequest(
        idempotency_hash=idempotency_hash,
        request_fingerprint=fingerprint,
        resource_id=resource_id,
        created_at=now,
        expires_at=now + timedelta(days=7),
    ))


async def _resolve_branch_sha(repository, token: str | None) -> str:
    provider = _provider_for(repository, token)
    if repository.provider == "github_public":
        await provider.verify_public_repository(repository.owner, repository.name)
    if repository.provider == "gitlab":
        project_id = repository.remote_repository_id or f"{repository.owner}/{repository.name}"
        return await provider.resolve_branch_commit(project_id, repository.target_branch)
    return await provider.resolve_branch_commit(repository.owner, repository.name, repository.target_branch)


def _encode_cursor(timestamp: datetime, item_id: str) -> str:
    raw = f"{timestamp.isoformat()}|{item_id}"
    return base64.urlsafe_b64encode(raw.encode("utf-8")).decode("ascii").rstrip("=")


def _decode_cursor(cursor: str) -> tuple[datetime, str]:
    try:
        decoded = base64.urlsafe_b64decode(cursor + "=" * (-len(cursor) % 4)).decode("utf-8")
        timestamp, item_id = decoded.rsplit("|", 1)
        parsed = datetime.fromisoformat(timestamp)
        if parsed.tzinfo is None:
            parsed = parsed.replace(tzinfo=timezone.utc)
        return parsed, item_id
    except (ValueError, UnicodeDecodeError):
        raise _api_error(status.HTTP_400_BAD_REQUEST, "INVALID_CURSOR", "Invalid pagination cursor") from None


def _timeline_key(entry: JobLogEntryResponse) -> tuple[datetime, str]:
    timestamp = datetime.fromisoformat(entry.timestamp)
    if timestamp.tzinfo is None:
        timestamp = timestamp.replace(tzinfo=timezone.utc)
    return timestamp.astimezone(timezone.utc), entry.event


def _safe_message(error_code: str | None) -> str | None:
    if not error_code:
        return None
    return SAFE_JOB_ERRORS.get(error_code, "The job failed; inspect its sanitized error code.")


def _job_response(job: UpdateJob, indexing: dict | None = None) -> JobResponse:
    # without a derivation (e.g. mutation responses) the fields stay null, never a guess.
    return JobResponse(
        indexing=indexing,
        display_status=job_display_status(job, indexing) if indexing else None,
        id=job.id,
        repository_id=job.repository_id,
        webhook_event_id=job.webhook_event_id,
        source=job.source,
        branch=job.branch,
        requested_commit_sha=job.requested_commit_sha,
        previous_commit_sha=job.previous_commit_sha,
        deployed_commit_sha=job.deployed_commit_sha,
        status=job.status,
        attempt=job.attempt,
        max_attempts=job.max_attempts,
        queued_at=job.queued_at.isoformat(),
        started_at=job.started_at.isoformat() if job.started_at else None,
        completed_at=job.completed_at.isoformat() if job.completed_at else None,
        duration_seconds=job.duration_seconds,
        error_code=job.error_code,
        error_message=_safe_message(job.error_code),
        worker=job.worker_id,
        correlation_id=job.correlation_id,
    )


@router.get("/events", response_model=EventPageResponse)
def list_events(
    limit: int = Query(default=50, ge=1, le=200),
    cursor: str | None = None,
    provider: str | None = None,
    repository_id: str | None = Query(default=None, alias="repositoryId"),
    _context: AdminContext = Depends(require_admin),
    db: Session = Depends(get_db),
):
    statement = select(WebhookEvent)
    if provider:
        statement = statement.where(WebhookEvent.provider == provider)
    if repository_id:
        statement = statement.where(WebhookEvent.repository_id == repository_id)
    if cursor:
        received_at, event_id = _decode_cursor(cursor)
        statement = statement.where(or_(
            WebhookEvent.received_at < received_at,
            and_(WebhookEvent.received_at == received_at, WebhookEvent.id < event_id),
        ))
    rows = list(db.scalars(
        statement.order_by(WebhookEvent.received_at.desc(), WebhookEvent.id.desc()).limit(limit + 1)
    ).all())
    page = rows[:limit]
    next_cursor = _encode_cursor(page[-1].received_at, page[-1].id) if len(rows) > limit else None
    return EventPageResponse(
        items=[EventResponse(
            id=row.id,
            provider=row.provider,
            repository_id=row.repository_id,
            branch=row.branch,
            commit_sha=row.commit_sha,
            event_type=row.event_type,
            validation_status=row.validation_status,
            disposition=row.disposition,
            correlation_id=row.correlation_id,
            received_at=row.received_at.isoformat(),
        ) for row in page],
        next_cursor=next_cursor,
    )


@router.get("/events/{event_id}", response_model=EventResponse)
def get_event(event_id: str, _context: AdminContext = Depends(require_admin), db: Session = Depends(get_db)):
    event = db.get(WebhookEvent, event_id)
    if event is None:
        raise _api_error(status.HTTP_404_NOT_FOUND, "EVENT_NOT_FOUND", "Event not found")
    return EventResponse(
        id=event.id,
        provider=event.provider,
        repository_id=event.repository_id,
        branch=event.branch,
        commit_sha=event.commit_sha,
        event_type=event.event_type,
        validation_status=event.validation_status,
        disposition=event.disposition,
        correlation_id=event.correlation_id,
        received_at=event.received_at.isoformat(),
    )


@router.get("/jobs", response_model=JobPageResponse)
def list_jobs(
    limit: int = Query(default=50, ge=1, le=200),
    cursor: str | None = None,
    repository_id: str | None = Query(default=None, alias="repositoryId"),
    job_status: str | None = Query(default=None, alias="status"),
    _context: AdminContext = Depends(require_admin),
    db: Session = Depends(get_db),
):
    statement = select(UpdateJob)
    if repository_id:
        statement = statement.where(UpdateJob.repository_id == repository_id)
    if job_status:
        statement = statement.where(UpdateJob.status == job_status)
    if cursor:
        queued_at, job_id = _decode_cursor(cursor)
        statement = statement.where(or_(
            UpdateJob.queued_at < queued_at,
            and_(UpdateJob.queued_at == queued_at, UpdateJob.id < job_id),
        ))
    rows = list(db.scalars(
        statement.order_by(UpdateJob.queued_at.desc(), UpdateJob.id.desc()).limit(limit + 1)
    ).all())
    page = rows[:limit]
    next_cursor = _encode_cursor(page[-1].queued_at, page[-1].id) if len(rows) > limit else None
    indexing = derive_job_indexing_page(db, page)
    return JobPageResponse(items=[_job_response(job, indexing.get(job.id, NOT_APPLICABLE)) for job in page], next_cursor=next_cursor)


@router.get("/jobs/{job_id}", response_model=JobResponse)
def get_job(job_id: str, _context: AdminContext = Depends(require_admin), db: Session = Depends(get_db)):
    job = db.get(UpdateJob, job_id)
    if job is None:
        raise _api_error(status.HTTP_404_NOT_FOUND, "JOB_NOT_FOUND", "Job not found")
    return _job_response(job, derive_job_indexing_page(db, [job]).get(job.id, NOT_APPLICABLE))


@router.get("/jobs/{job_id}/logs", response_model=JobLogPageResponse)
def list_job_logs(
    job_id: str,
    limit: int = Query(default=50, ge=1, le=200),
    cursor: str | None = None,
    _context: AdminContext = Depends(require_admin),
    db: Session = Depends(get_db),
):
    job = db.get(UpdateJob, job_id)
    if job is None:
        raise _api_error(status.HTTP_404_NOT_FOUND, "JOB_NOT_FOUND", "Job not found")
    timeline = [JobLogEntryResponse(
        timestamp=job.queued_at.isoformat(), level="INFO", event="job.queued", state="QUEUED",
        error_code=None, correlation_id=job.correlation_id, details={"source": job.source},
    )]
    if job.started_at:
        timeline.append(JobLogEntryResponse(
            timestamp=job.started_at.isoformat(), level="INFO", event="job.started", state="RUNNING",
            error_code=None, correlation_id=job.correlation_id, details={"worker": job.worker_id},
        ))
    if job.status not in {"QUEUED", "RUNNING", *TERMINAL_JOB_STATES}:
        timeline.append(JobLogEntryResponse(
            timestamp=job.updated_at.isoformat(), level="INFO", event="job.state_changed", state=job.status,
            error_code=job.error_code, correlation_id=job.correlation_id, details={"message": _safe_message(job.error_code)},
        ))
    if job.status in TERMINAL_JOB_STATES and job.completed_at:
        timeline.append(JobLogEntryResponse(
            timestamp=job.completed_at.isoformat(),
            level="ERROR" if job.status == "FAILED" else "INFO",
            event="job.completed", state=job.status, error_code=job.error_code,
            correlation_id=job.correlation_id, details={"message": _safe_message(job.error_code)},
        ))
    timeline.sort(key=_timeline_key)
    if cursor:
        after_timestamp, after_event = _decode_cursor(cursor)
        timeline = [item for item in timeline if _timeline_key(item) > (after_timestamp, after_event)]
    page = timeline[:limit]
    next_cursor = _encode_cursor(*_timeline_key(page[-1])) if len(timeline) > limit else None
    return JobLogPageResponse(items=page, next_cursor=next_cursor)


@router.get("/repositories/{repository_id}/versions", response_model=VersionPageResponse)
def list_versions(
    repository_id: str,
    limit: int = Query(default=50, ge=1, le=200),
    cursor: str | None = None,
    _context: AdminContext = Depends(require_admin),
    db: Session = Depends(get_db),
):
    _find_repository(db, repository_id)
    statement = select(ProjectVersion).where(ProjectVersion.repository_id == repository_id)
    if cursor:
        published_at, version_id = _decode_cursor(cursor)
        statement = statement.where(or_(
            ProjectVersion.published_at < published_at,
            and_(ProjectVersion.published_at == published_at, ProjectVersion.id < version_id),
        ))
    rows = list(db.scalars(
        statement.order_by(ProjectVersion.published_at.desc(), ProjectVersion.id.desc()).limit(limit + 1)
    ).all())
    page = rows[:limit]
    next_cursor = _encode_cursor(page[-1].published_at, page[-1].id) if len(rows) > limit else None
    return VersionPageResponse(items=[VersionResponse(
        id=row.id,
        source=row.source,
        commit_sha=row.commit_sha,
        archive_digest=row.upload_digest,
        previous_version_id=row.previous_version_id,
        job_id=row.job_id,
        published_at=row.published_at.isoformat(),
    ) for row in page], next_cursor=next_cursor)


@router.get("/settings", response_model=RuntimeSettingsResponse)
def get_runtime_settings(_context: AdminContext = Depends(require_admin)):
    from .worker import RETRY_DELAYS
    from .webhook_receiver import RATE_REFILL_PER_SECOND
    from .runtime_limits import MIB, upload_limits, workspace_limits

    try:
        # the same parsing as the upload path and the worker, so the page shows effective values.
        uploads, workspace = upload_limits(), workspace_limits()
    except ValueError:
        raise _api_error(500, "SETTINGS_INVALID", "Runtime limits are not valid positive integers") from None
    return RuntimeSettingsResponse(
        **uploads,
        workspace_max_size_mb=workspace["max_bytes"] // MIB,
        workspace_max_files=workspace["max_files"],
        retry_delays_seconds=list(RETRY_DELAYS),
        max_attempts=4,
        webhook_rate_limit_per_minute=int(RATE_REFILL_PER_SECOND * 60),
    )


@router.get("/operations/status", response_model=ServiceStatusResponse)
async def get_service_status(
    _context: AdminContext = Depends(require_admin),
    db: Session = Depends(get_db),
):
    now = utc_now()
    active = list(db.scalars(select(UpdateJob).where(
        UpdateJob.lease_expires_at.is_not(None),
        UpdateJob.status.in_(("RUNNING", "FETCHING", "CHECKING_OUT", "DEPLOYING", "CODE_UPDATED", "REINDEXING", "REINDEX_REQUESTED")),
    )).all())
    active.extend(db.scalars(select(IndexJob).where(
        IndexJob.lease_expires_at.is_not(None),
        IndexJob.status.in_(("RUNNING", "RECONCILING")),
    )).all())
    fresh_lease = any(
        job.heartbeat_at is not None
        and (job.lease_expires_at.replace(tzinfo=timezone.utc) if job.lease_expires_at.tzinfo is None else job.lease_expires_at)
        > now
        and (job.heartbeat_at.replace(tzinfo=timezone.utc) if job.heartbeat_at.tzinfo is None else job.heartbeat_at)
        > now - timedelta(seconds=60)
        for job in active
    )
    worker_status = "busy" if fresh_lease else "stale" if active else "unknown"
    if not active:
        worker_status = await _idle_worker_status()

    codegraph_url = os.getenv("CODEGRAPH_URL", "http://codegraph:8080").rstrip("/") + "/ping"
    codegraph_status = "unavailable"
    timeout = aiohttp.ClientTimeout(total=1.5)
    try:
        async with aiohttp.ClientSession(timeout=timeout, trust_env=False) as client:
            async with client.get(codegraph_url, allow_redirects=False) as response:
                if response.status < 400:
                    codegraph_status = "healthy"
    except (aiohttp.ClientError, TimeoutError):
        pass
    return ServiceStatusResponse(
        checked_at=now.isoformat(), database="healthy", codegraph=codegraph_status, worker=worker_status,
    )


async def _idle_worker_status():
    url = os.getenv("WORKER_HEALTH_URL", "http://git-worker:9090/health")
    try:
        async with aiohttp.ClientSession(timeout=aiohttp.ClientTimeout(total=1.5), trust_env=False) as client:
            async with client.get(url, allow_redirects=False) as response:
                if response.status != 200:
                    return "unknown"
                payload = await response.json()
                alive = payload.get("loop_alive") if isinstance(payload, dict) else None
                return "healthy" if alive is True else "stale" if alive is False else "unknown"
    except (aiohttp.ClientError, TimeoutError, ValueError):
        return "unknown"


@router.get("/operations/summary", response_model=OperationsSummaryResponse)
async def get_operations_summary(
    context: AdminContext = Depends(require_admin),
    db: Session = Depends(get_db),
):
    repository_count = db.scalar(select(func.count()).select_from(Repository).where(Repository.deleted_at.is_(None))) or 0
    synced_repository_count = db.scalar(select(func.count()).select_from(Repository).where(
        Repository.deleted_at.is_(None), or_(
            Repository.current_commit_sha.is_not(None), Repository.status == "SYNCED",
        ),
    )) or 0
    active_job_count = db.scalar(select(func.count()).select_from(UpdateJob).where(
        UpdateJob.status.not_in(TERMINAL_JOB_STATES),
    )) or 0
    failed_job_count = db.scalar(select(func.count()).select_from(UpdateJob).where(UpdateJob.status == "FAILED")) or 0
    recent_events = list(db.scalars(
        select(WebhookEvent).order_by(WebhookEvent.received_at.desc(), WebhookEvent.id.desc()).limit(6)
    ).all())
    recent_jobs = list(db.scalars(
        select(UpdateJob).order_by(UpdateJob.queued_at.desc(), UpdateJob.id.desc()).limit(6)
    ).all())
    recent_indexing = derive_job_indexing_page(db, recent_jobs)
    return OperationsSummaryResponse(
        repository_count=repository_count,
        synced_repository_count=synced_repository_count,
        active_job_count=active_job_count,
        failed_job_count=failed_job_count,
        recent_events=[EventResponse(
            id=row.id, provider=row.provider, repository_id=row.repository_id, branch=row.branch,
            commit_sha=row.commit_sha, event_type=row.event_type, validation_status=row.validation_status,
            disposition=row.disposition, correlation_id=row.correlation_id, received_at=row.received_at.isoformat(),
        ) for row in recent_events],
        recent_jobs=[_job_response(job, recent_indexing.get(job.id, NOT_APPLICABLE)) for job in recent_jobs],
        services=await get_service_status(context, db),
    )


def _record_idempotent_job(
    db: Session,
    context: AdminContext,
    request: Request,
    *,
    operation: str,
    resource_id: str,
    key: str,
    job: UpdateJob,
    now: datetime,
) -> None:
    fingerprint = _request_fingerprint(operation, resource_id)
    _store_idempotency(
        db,
        _idempotency_digest(context, operation, key),
        fingerprint,
        job.id,
        now,
    )
    db.add(job)
    _audit(
        db,
        request,
        action=operation.split(":", maxsplit=1)[0],
        resource_type="job",
        resource_id=job.id,
        actor=context.user,
        details={"repository_id": job.repository_id},
    )


def _idempotent_job_or_none(
    db: Session, idempotency_hash: str, fingerprint: str,
) -> JobResponse | None:
    existing = _existing_idempotent_job(db, idempotency_hash, fingerprint)
    return _job_response(existing) if existing else None


@router.post("/repositories/{repository_id}/sync", response_model=JobResponse, status_code=status.HTTP_202_ACCEPTED)
async def request_repository_sync(
    repository_id: str,
    request: Request,
    idempotency_key: str = Header(alias="Idempotency-Key"),
    context: AdminContext = Depends(require_csrf),
    db: Session = Depends(get_db),
):
    repository = _find_repository(db, repository_id)
    if not repository.enabled or repository.provider == "manual" or not repository.target_branch:
        raise _api_error(status.HTTP_409_CONFLICT, "REPOSITORY_SYNC_UNAVAILABLE", "Repository cannot be synchronized")
    operation = f"repository.sync:{repository.id}"
    idempotency_hash = _idempotency_digest(context, operation, idempotency_key)
    fingerprint = _request_fingerprint(operation, repository.id)
    duplicate = _idempotent_job_or_none(db, idempotency_hash, fingerprint)
    if duplicate:
        return duplicate

    try:
        token = None
        if repository.provider != "github_public":
            encryption = CredentialEncryptionService.from_environment()
            verify_or_initialize_key_check(db, encryption, allow_initialize=False)
            token = _provider_token(repository, encryption)
        requested_sha = await _resolve_branch_sha(repository, token)
    except HTTPException:
        raise
    except ProviderRequestError as error:
        if repository.provider == "github_public":
            code = str(error)
            messages = {
                "PUBLIC_REPOSITORY_UNAVAILABLE": "Repository is not publicly accessible",
                "PUBLIC_BRANCH_NOT_FOUND": "Public repository branch was not found",
                "PROVIDER_RATE_LIMITED": "GitHub rate limit reached; wait before retrying",
                "PROVIDER_PERMISSION_DENIED": "GitHub denied this request",
                "PROVIDER_UNAVAILABLE": "GitHub is temporarily unavailable",
                "PROVIDER_RESPONSE_INVALID": "GitHub response is invalid",
            }
            if code in messages:
                raise _api_error(429 if code == "PROVIDER_RATE_LIMITED" else 502, code, messages[code],
                                 headers={"Retry-After": str(error.retry_after)} if error.retry_after else None) from None
        if str(error) == "PROVIDER_NOT_FOUND":
            raise _api_error(502, "PROVIDER_PROJECT_NOT_FOUND", "The provider has no such project or branch") from None
        raise _api_error(502, "PROVIDER_SYNC_RESOLUTION_FAILED", "The branch commit could not be resolved") from None
    except (CredentialConfigurationError, CredentialIntegrityError, ValueError):
        raise _api_error(
            status.HTTP_502_BAD_GATEWAY,
            "PROVIDER_SYNC_RESOLUTION_FAILED",
            "The branch commit could not be resolved",
        ) from None

    now = utc_now()
    job = UpdateJob(
        id=new_id(), repository_id=repository.id, source="MANUAL_SYNC", branch=repository.target_branch,
        requested_commit_sha=requested_sha, status="QUEUED", attempt=0, max_attempts=4,
        available_at=now, correlation_id=request.state.correlation_id, queued_at=now,
        created_at=now, updated_at=now, expires_at=now + timedelta(days=retention_days()),
    )
    _record_idempotent_job(
        db, context, request, operation=operation, resource_id=repository.id,
        key=idempotency_key, job=job, now=now,
    )
    try:
        db.commit()
        registry.inc('update_jobs_total', provider=repository.provider, source=job.source)
        event('admin_job_created', correlation_id=job.correlation_id, job_id=job.id, repository_id=repository.id)
    except IntegrityError:
        db.rollback()
        duplicate = _idempotent_job_or_none(db, idempotency_hash, fingerprint)
        if duplicate:
            return duplicate
        raise _api_error(status.HTTP_409_CONFLICT, "IDEMPOTENCY_CONFLICT", "The sync request conflicted with another request") from None
    return _job_response(job)


@router.post("/jobs/{job_id}/retry", response_model=JobResponse, status_code=status.HTTP_202_ACCEPTED)
def retry_job(
    job_id: str,
    request: Request,
    idempotency_key: str = Header(alias="Idempotency-Key"),
    context: AdminContext = Depends(require_csrf),
    db: Session = Depends(get_db),
):
    source_job = db.get(UpdateJob, job_id)
    if source_job is None:
        raise _api_error(status.HTTP_404_NOT_FOUND, "JOB_NOT_FOUND", "Job not found")
    if source_job.status != "FAILED" or source_job.source == "MANUAL_UPLOAD" or not source_job.requested_commit_sha:
        raise _api_error(status.HTTP_409_CONFLICT, "JOB_RETRY_UNAVAILABLE", "This job cannot be retried")
    operation = f"job.retry:{source_job.id}"
    idempotency_hash = _idempotency_digest(context, operation, idempotency_key)
    fingerprint = _request_fingerprint(operation, source_job.id)
    duplicate = _idempotent_job_or_none(db, idempotency_hash, fingerprint)
    if duplicate:
        return duplicate

    now = utc_now()
    job = UpdateJob(
        id=new_id(), repository_id=source_job.repository_id, source=source_job.source,
        branch=source_job.branch, requested_commit_sha=source_job.requested_commit_sha,
        previous_commit_sha=source_job.previous_commit_sha, retry_of_job_id=source_job.id,
        status="QUEUED", attempt=0, max_attempts=source_job.max_attempts, available_at=now,
        correlation_id=request.state.correlation_id, queued_at=now, created_at=now, updated_at=now,
        expires_at=now + timedelta(days=retention_days()),
    )
    _record_idempotent_job(
        db, context, request, operation=operation, resource_id=source_job.id,
        key=idempotency_key, job=job, now=now,
    )
    try:
        db.commit()
        registry.inc('update_jobs_total', provider='unknown', source=job.source)
        event('admin_job_created', correlation_id=job.correlation_id, job_id=job.id, repository_id=job.repository_id)
    except IntegrityError:
        db.rollback()
        duplicate = _idempotent_job_or_none(db, idempotency_hash, fingerprint)
        if duplicate:
            return duplicate
        raise _api_error(status.HTTP_409_CONFLICT, "IDEMPOTENCY_CONFLICT", "The retry request conflicted with another request") from None
    return _job_response(job)

@router.post("/repositories/{repository_id}/rollback", response_model=JobResponse, status_code=status.HTTP_202_ACCEPTED)
def request_repository_rollback(
    repository_id: str, payload: RollbackRequest, request: Request,
    idempotency_key: str = Header(alias="Idempotency-Key"),
    context: AdminContext = Depends(require_csrf), db: Session = Depends(get_db),
):
    repository = _find_repository(db, repository_id)
    operation = f"repository.rollback:{repository.id}"
    idempotency_hash = _idempotency_digest(context, operation, idempotency_key)
    fingerprint = _request_fingerprint(operation, payload.version_id)
    duplicate = _idempotent_job_or_none(db, idempotency_hash, fingerprint)
    if duplicate:
        return duplicate
    version = db.get(ProjectVersion, payload.version_id)
    if version is None or version.repository_id != repository.id:
        raise _api_error(404, "VERSION_NOT_FOUND", "Version not found")
    if (not repository.enabled or repository.provider == "manual" or not repository.target_branch
            or not version.commit_sha or not re.fullmatch(r"[0-9a-f]{40}(?:[0-9a-f]{24})?", version.commit_sha)):
        raise _api_error(409, "ROLLBACK_UNAVAILABLE", "This version cannot be restored through Git")
    now = utc_now()
    job = UpdateJob(
        id=new_id(), repository_id=repository.id, source="ROLLBACK", branch=repository.target_branch,
        requested_commit_sha=version.commit_sha, status="QUEUED", attempt=0, max_attempts=4,
        available_at=now, correlation_id=request.state.correlation_id, queued_at=now,
        created_at=now, updated_at=now, expires_at=now + timedelta(days=retention_days()),
    )
    _record_idempotent_job(db, context, request, operation=operation, resource_id=version.id,
                           key=idempotency_key, job=job, now=now)
    try:
        db.commit()
    except IntegrityError:
        db.rollback()
        duplicate = _idempotent_job_or_none(db, idempotency_hash, fingerprint)
        if duplicate:
            return duplicate
        raise _api_error(409, "IDEMPOTENCY_CONFLICT", "The rollback request conflicted") from None
    registry.inc('update_jobs_total', provider=repository.provider, source=job.source)
    event('admin_job_created', correlation_id=job.correlation_id, job_id=job.id, repository_id=repository.id)
    return _job_response(job)
