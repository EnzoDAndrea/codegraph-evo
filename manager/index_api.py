# Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
from __future__ import annotations

import hashlib
import os
from contextlib import nullcontext
from datetime import timedelta, timezone
from pathlib import Path
from uuid import UUID

from fastapi import APIRouter, Depends, Header, HTTPException, Query, Request
from sqlalchemy import and_, or_, select
from sqlalchemy.exc import IntegrityError
from sqlalchemy.orm import Session

from .admin_api import AdminContext, _find_repository, require_admin, require_csrf
from .codegraph_control import builder_presence
from .database import get_db
from .index_control import IndexControlError, project_index_status, read_index_status, validate_configuration
from .index_jobs import SAFE_COUNTS, SAFE_EVENTS, SAFE_INDEX_CODES, SAFE_PHASES, validated_ack, _SQLITE_INDEX_LOCK
from .index_latest import sync_latest_target
from .models import IndexJob, IndexJobLog, IndexJobObservation, EngineResourceObservation, ProjectVersion, utc_now
from .schemas import (IndexJobCreateRequest, IndexJobPageResponse, IndexJobResponse,
                      IndexLogEntryResponse, IndexLogPageResponse)
from .schemas import IndexObservationResponse, EngineResourcesResponse, RepositoryIndexJobCreateRequest, RepositoryResourcesResponse
from .repository_runtime import repository_mode, current_repository, repository_scope, scoped_root, ready_repository
from .models import RepositoryRuntime, RepositoryIndexTarget, RepositoryResourceObservation
from .runtime_provisioning_status import provisioning_status
from .index_observations import ObservationConfig
from .ui_api import _api_error, _decode_cursor, _encode_cursor


router = APIRouter(prefix="/api/v1", tags=["Index"])


def _collector_status(request, row, job=None):
    collector = getattr(request.app.state, "index_observation_collector", None)
    config = collector.config if collector else ObservationConfig.environment()
    state, reason = collector.observation_state(row, job=job) if collector else ("unavailable", "COLLECTOR_UNAVAILABLE")
    return config, state, reason


@router.get("/index-jobs/{job_id}/observation", response_model=IndexObservationResponse)
def get_index_observation(job_id: UUID, request: Request, _context: AdminContext = Depends(require_admin),
                          db: Session = Depends(get_db)):
    job = _find_job(db, job_id)
    row = db.get(IndexJobObservation, job.id)
    config, state, reason = _collector_status(request, row, job)
    payload = row.payload if row and row.attempt == job.attempt and row.operation_id == job.operation_id else None
    return IndexObservationResponse(job_id=job.id, operation_id=job.operation_id, attempt=job.attempt,
                                    observed_at=utc_now(), state=state,
                                    reason_code=f"INDEX_OBSERVATION_{reason}" if reason else None,
                                    progress=payload, refresh_interval_seconds=config.poll, stale_after_seconds=config.stale)


@router.get("/engine/resources", response_model=EngineResourcesResponse)
def get_engine_resources(request: Request, _context: AdminContext = Depends(require_admin), db: Session = Depends(get_db)):
    row = db.get(EngineResourceObservation, 1)
    config, state, reason = _collector_status(request, row)
    return EngineResourcesResponse(observed_at=utc_now(), state=state,
                                   reason_code=f"RESOURCE_SAMPLE_{reason}" if reason else None,
                                   sample=row.payload if row else None,
                                   thresholds={"warningPercent": config.warning, "criticalPercent": config.critical},
                                   refresh_interval_seconds=config.poll, stale_after_seconds=config.stale)


def _utc(value):
    return value.replace(tzinfo=timezone.utc) if value is not None and value.tzinfo is None else value


def _job_response(job: IndexJob) -> IndexJobResponse:
    ack = validated_ack(job, job.ack)
    invalid_success = job.status == "SUCCESS" and ack is None
    return IndexJobResponse(
        id=job.id, operation_id=job.operation_id, mode=job.mode, recompute_embeddings=bool(job.recompute_embeddings), scope=job.scope, repository_id=job.repository_id,
        origin=job.origin, target_revision=job.target_revision, superseded_by_revision=job.superseded_by_revision,
        status="UNVERIFIABLE" if invalid_success else job.status, attempt=job.attempt,
        queued_at=_utc(job.queued_at), started_at=_utc(job.started_at), completed_at=_utc(job.completed_at),
        error_code="INDEX_UNVERIFIABLE" if invalid_success else (job.error_code if job.error_code in SAFE_INDEX_CODES else None),
        ack=ack,
    )


def _find_job(db: Session, job_id: UUID) -> IndexJob:
    job = db.get(IndexJob, str(job_id))
    if job is None:
        raise _api_error(404, "INDEX_JOB_NOT_FOUND", "Index job not found")
    return job


@router.post("/index-jobs", status_code=202, response_model=IndexJobResponse)
def create_index_job(
    body: IndexJobCreateRequest, context: AdminContext = Depends(require_csrf),
    idempotency_key: str = Header(alias="Idempotency-Key"), db: Session = Depends(get_db),
):
    if repository_mode():
        raise _api_error(409, "REPOSITORY_REQUIRED", "Select a repository")
    return _admit_index_job(body, context, idempotency_key, db)


def _admit_index_job(body, context, idempotency_key, db):
    value = current_repository()
    scope = "repository" if value else "global"
    if not 16 <= len(idempotency_key) <= 128:
        raise _api_error(422, "IDEMPOTENCY_KEY_INVALID", "Invalid idempotency key")
    digest = hashlib.sha256(f"{context.user.id}:index-job:{value or 'global'}:{idempotency_key}".encode()).hexdigest()
    # the recompute request is part of the fingerprint (same key, other flag -> 409)
    flag = ":recompute-embeddings" if body.recompute_embeddings else ""
    fingerprint = hashlib.sha256(f"{body.mode}:{scope}:{value or 'global'}{flag}".encode()).hexdigest()

    def existing():
        job = db.scalar(select(IndexJob).where(IndexJob.idempotency_hash == digest))
        if job is not None and job.request_fingerprint != fingerprint:
            raise _api_error(409, "IDEMPOTENCY_KEY_REUSED", "Idempotency key was used for another request")
        return job

    with _SQLITE_INDEX_LOCK if db.get_bind().dialect.name == "sqlite" else nullcontext():
        # Serialize manual admission with automatic claim/publication latest.
        sync_latest_target(db)
        job = existing()
        if job is None:
            if value and db.scalar(select(ProjectVersion.id).where(ProjectVersion.repository_id == value).limit(1)) is None:
                # / E-18: reject instead of queueing a job that can only fail; no job is created.
                raise _api_error(409, "INDEX_NO_PUBLISHED_VERSION",
                                 "The repository has no published version to index; synchronize or upload it first")
            if value and not ready_repository(db, value):
                raise _api_error(503, "REPOSITORY_ENGINE_UNAVAILABLE", "Repository runtime is not ready")
            active = db.scalar(select(IndexJob).where(IndexJob.repository_id == value, IndexJob.status.in_(("QUEUED", "RUNNING", "RECONCILING"))).order_by(IndexJob.queued_at).limit(1))
            if active is not None:
                raise HTTPException(409, detail={"code": "INDEX_BUSY", "message": "Index operation already active", "activeJobId": active.id})
            control = os.getenv("INDEX_QUERY_CONTROL_DIR")
            if control and value:
                control = str(scoped_root(control, value))
            if control and (Path(control, "owner.json").exists() or any(Path(control, "requests").glob("*.json"))):
                raise HTTPException(409, detail={"code": "INDEX_BUSY", "message": "Index ownership requires reconciliation", "activeJobId": None})
            try:
                validate_configuration()
            except IndexControlError as error:
                raise _api_error(503, error.code, "Index service not configured") from None
            now = utc_now()
            job = IndexJob(mode=body.mode, recompute_embeddings=body.recompute_embeddings, scope=scope, repository_id=value, idempotency_hash=digest,
                           request_fingerprint=fingerprint, available_at=now, queued_at=now,
                           expires_at=now + timedelta(days=90))
            try:
                db.add(job)
                db.flush()
                db.add(IndexJobLog(job_id=job.id, sequence=1, attempt=0, timestamp=now,
                                   phase="queue", event="queued", code="INDEX_QUEUED", counts={}))
                db.commit()
            except IntegrityError:
                db.rollback()
                job = existing()
                if job is None:
                    raise _api_error(503, "INDEX_QUEUE_UNAVAILABLE", "Index queue unavailable") from None
        return _job_response(job)


@router.get("/index-jobs", response_model=IndexJobPageResponse)
def list_index_jobs(
    limit: int = Query(default=50, ge=1, le=200), cursor: str | None = None,
    _context: AdminContext = Depends(require_admin), db: Session = Depends(get_db),
    repository_id: UUID | None = None,
):
    query = select(IndexJob)
    if repository_id is not None:
        query = query.where(IndexJob.repository_id == str(repository_id))
    if cursor is not None:
        timestamp, item_id = _decode_cursor(cursor)
        query = query.where(or_(IndexJob.queued_at < timestamp,
                                and_(IndexJob.queued_at == timestamp, IndexJob.id < item_id)))
    jobs = db.scalars(query.order_by(IndexJob.queued_at.desc(), IndexJob.id.desc()).limit(limit + 1)).all()
    selected = jobs[:limit]
    next_cursor = _encode_cursor(selected[-1].queued_at, selected[-1].id) if len(jobs) > limit else None
    return IndexJobPageResponse(items=[_job_response(job) for job in selected], next_cursor=next_cursor)


@router.get("/index-jobs/{job_id}", response_model=IndexJobResponse)
def get_index_job(job_id: UUID, _context: AdminContext = Depends(require_admin), db: Session = Depends(get_db)):
    return _job_response(_find_job(db, job_id))


@router.get("/index-jobs/{job_id}/logs", response_model=IndexLogPageResponse)
def get_index_logs(
    job_id: UUID, limit: int = Query(default=50, ge=1, le=200), cursor: int = Query(default=0, ge=0),
    _context: AdminContext = Depends(require_admin), db: Session = Depends(get_db),
):
    _find_job(db, job_id)
    logs = db.scalars(select(IndexJobLog).where(IndexJobLog.job_id == str(job_id), IndexJobLog.sequence > cursor)
                      .order_by(IndexJobLog.sequence).limit(limit + 1)).all()
    selected = logs[:limit]
    items = [IndexLogEntryResponse(
        sequence=entry.sequence, timestamp=_utc(entry.timestamp), attempt=entry.attempt,
        phase=entry.phase if entry.phase in SAFE_PHASES else "reconciliation",
        event=entry.event if entry.event in SAFE_EVENTS else "unverifiable",
        code=entry.code if entry.code in SAFE_INDEX_CODES else "INDEX_UNVERIFIABLE",
        counts={key: value for key, value in (entry.counts or {}).items()
                if key in SAFE_COUNTS and type(value) is int and 0 <= value <= 2**63 - 1},
    ) for entry in selected]
    return IndexLogPageResponse(items=items, next_cursor=str(selected[-1].sequence) if len(logs) > limit else None)


@router.get("/repositories/{repository_id}/index-status")
async def get_repository_index_status(
    repository_id: UUID, _context: AdminContext = Depends(require_admin), db: Session = Depends(get_db),
):
    repository = _find_repository(db, str(repository_id))
    version = db.scalar(select(ProjectVersion).where(ProjectVersion.repository_id == str(repository_id))
                        .order_by(ProjectVersion.generation.desc()).limit(1))
    published = None if version is None else {
        "commitSha": version.commit_sha, "generation": version.generation, "jobId": version.job_id,
    }
    provider = repository.provider
    path = str((scoped_root(Path(os.getenv("PROJECTS_ROOT", "/projects")), str(repository_id)) if repository_mode() else Path(os.getenv("PROJECTS_ROOT", "/projects"))) / repository.project_name)
    runtime = db.get(RepositoryRuntime, str(repository_id)) if repository_mode() else None
    runtime_state = runtime.state if runtime else "pending"
    routing_epoch = runtime.routing_epoch if runtime else None
    provisioning = provisioning_status(db, str(repository_id)) if repository_mode() else None
    target = db.get(RepositoryIndexTarget,str(repository_id)) if repository_mode() else None
    latest = dict(targetRevision=target.revision,snapshots=target.snapshots,modelProfile=target.expected_model,fullRequired=target.full_required) if target else None
    db.rollback()
    try:
        with repository_scope(str(repository_id)) if repository_mode() else nullcontext():
            payload = await read_index_status()
        result = project_index_status(str(repository_id), provider, path, published, payload)
        if repository_mode():
            result.update(runtimeState=runtime_state, routingEpoch=routing_epoch, runtimeProvisioning=provisioning)
            served = payload.get("queryGeneration") or {}
            snapshots = served.get("servedSnapshots") or []
            ref = next((item for item in snapshots if item.get("repositoryId") == str(repository_id)),None)
            result["served"] = dict(generation=served.get("servedGeneration"),revision=ref.get("commitSha"),treeDigest=ref.get("treeDigest"),modelProfile=served.get("servedModelProfile")) if ref and result.get("queryAvailable") else None
            result["latest"] = latest
            freshness = (result.get("queryGeneration") or {}).get("freshness","unknown")
            if latest and result["served"] and (latest["snapshots"] != snapshots or latest["modelProfile"] != served.get("servedModelProfile")):
                freshness="stale"
                result["queryGeneration"]["freshness"]="stale"
            result["freshness"] = freshness
        return result
    except IndexControlError as error:
        result = project_index_status(str(repository_id), provider, path, published, {"workspaces": []})
        result.update(status="unavailable", reasonCode=error.code)
        if repository_mode():
            result.update(runtimeState=runtime_state, routingEpoch=routing_epoch, runtimeProvisioning=provisioning)
            result.update(served=None,latest=latest,freshness="unknown")
        return result


@router.post("/repositories/{repository_id}/index-jobs", status_code=202, response_model=IndexJobResponse)
def create_repository_index_job(repository_id: UUID, body: RepositoryIndexJobCreateRequest,
    context: AdminContext = Depends(require_csrf), idempotency_key: str = Header(alias="Idempotency-Key"),
    db: Session = Depends(get_db)):
    _find_repository(db, str(repository_id))
    if not repository_mode():
        raise _api_error(409, "REPOSITORY_SCOPE_UNSUPPORTED", "Repository runtime is not enabled")
    with repository_scope(str(repository_id)):
        # Replay remains available even when the runtime was tombstoned.
        return _admit_index_job(body, context, idempotency_key, db)


@router.get("/repositories/{repository_id}/index-jobs", response_model=IndexJobPageResponse)
def list_repository_index_jobs(repository_id: UUID, limit: int = Query(default=50, ge=1, le=200),
    cursor: str | None = None, context: AdminContext = Depends(require_admin), db: Session = Depends(get_db)):
    _find_repository(db, str(repository_id))
    return list_index_jobs(limit, cursor, context, db, repository_id)


@router.get("/repositories/{repository_id}/engine/resources", response_model=RepositoryResourcesResponse)
def get_repository_resources(repository_id: UUID, request: Request, _context: AdminContext = Depends(require_admin), db: Session = Depends(get_db)):
    _find_repository(db, str(repository_id))
    from .schemas import EngineResourceSample
    from .index_observations import ObservationConfig
    config = ObservationConfig.environment()
    samples = {}
    collector = getattr(request.app.state,"index_observation_collector",None)
    for role in ("reader", "builder"):
        row = db.get(RepositoryResourceObservation, (str(repository_id), role))
        sample = EngineResourceSample.model_validate(row.payload).model_dump(mode="json", by_alias=True) if row else None
        child = getattr(collector,"collectors",{}).get((str(repository_id),role))
        state = child.observation_state(row)[0] if child else "unavailable"
        samples[role] = dict(state=state, sample=sample)
    # an admitted indexing whose builder has not taken its lock yet is one that is starting
    presence = builder_presence(Path(os.getenv("SIGNAL_DIR", "/signals")) / str(repository_id))
    if presence == "off" and db.scalar(select(IndexJob.id).where(IndexJob.repository_id == str(repository_id),
                                                               IndexJob.status.in_(("RUNNING", "RECONCILING"))).limit(1)):
        presence = "starting"
    samples["builder"]["lifecycle"] = presence
    return dict(repositoryId=str(repository_id), observedAt=utc_now(), roles=samples,
                thresholds=dict(warningPercent=config.warning, criticalPercent=config.critical),
                refreshIntervalSeconds=config.poll, staleAfterSeconds=config.stale)
