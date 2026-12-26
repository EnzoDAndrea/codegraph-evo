# Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
"""indexing state of sync jobs, derived on read from persisted index jobs.

Option B approved by the author on 2026-10-25: the persisted sync job status, its lease and the
queue are unchanged; the API adds ``indexing`` and ``displayStatus`` so a published job is shown as
completed only after the indexing that covers its publication succeeded.
"""

from __future__ import annotations

from datetime import datetime, timezone
from types import SimpleNamespace

from sqlalchemy import func, or_, select
from sqlalchemy.orm import Session

from .models import IndexJob, UpdateJob

ACTIVE = ("QUEUED", "RUNNING", "RECONCILING")
FAILED = ("FAILED", "UNVERIFIABLE")
NOT_APPLICABLE = {"state": "not_applicable", "indexJobId": None, "indexStatus": None, "matchedBy": None}
DISPLAY = {"indexed": "SUCCESS", "indexing": "INDEXING", "superseded": "SUPERSEDED", "index_failed": "INDEX_FAILED",
           "not_requested": "PUBLISHED"}


def _utc(value: datetime | None) -> datetime | None:
    if value is None:
        return None
    return value.replace(tzinfo=timezone.utc) if value.tzinfo is None else value.astimezone(timezone.utc)


def _acknowledges(index_job: IndexJob, job_id: str) -> bool:
    snapshots = (index_job.ack or {}).get("snapshots") if isinstance(index_job.ack, dict) else None
    return any(isinstance(item, dict) and item.get("jobId") == job_id for item in snapshots or [])


def _requests(index_job: IndexJob, job_id: str) -> bool:
    snapshots = index_job.request_snapshots if isinstance(index_job.request_snapshots, list) else []
    return any(isinstance(item, dict) and item.get("jobId") == job_id for item in snapshots)


def _newer_publication(job: UpdateJob, syncs) -> bool:
    """a later sync of the same repository is already published (its round replaces this one)."""
    completed = _utc(job.completed_at)
    if completed is None:
        return False
    for other in syncs or []:
        other_completed = _utc(other.completed_at)
        if (other.id != job.id and other.status == "SUCCESS" and other.repository_id == job.repository_id
                and other_completed is not None and other_completed > completed):
            return True
    return False


def _relevant(index_job: IndexJob, job: UpdateJob) -> bool:
    """Same repository (or global scope) and not started before the sync job started."""
    if index_job.scope != "global" and index_job.repository_id != job.repository_id:
        return False
    if _acknowledges(index_job, job.id):
        return True
    since = _utc(job.started_at) or _utc(job.queued_at)
    started = _utc(index_job.started_at)
    return started is None or since is None or started >= since


def derive(job: UpdateJob, index_jobs: list[IndexJob], syncs=None) -> dict:
    """``indexing`` of one sync job from the index jobs of its repository (any order).

    ``syncs`` are the published sync jobs used to detect a newer publication: at most one
    sync per repository is shown INDEXING.
    """
    if job.status != "SUCCESS" or not job.repository_id:
        return dict(NOT_APPLICABLE)
    candidates = sorted((item for item in index_jobs if _relevant(item, job)),
                        key=lambda item: (_utc(item.queued_at) or datetime.min.replace(tzinfo=timezone.utc), item.id))
    completed = _utc(job.completed_at)

    def result(state, item=None, matched=None):
        return {"state": state, "indexJobId": item.id if item else None,
                "indexStatus": item.status if item else None, "matchedBy": matched}

    for item in candidates:
        if item.status == "SUCCESS" and _acknowledges(item, job.id):
            return result("indexed", item, "ack_snapshot")
    for item in candidates:
        started = _utc(item.started_at)
        if item.status == "SUCCESS" and completed is not None and started is not None and started >= completed:
            return result("indexed", item, "later_index")
    active = [item for item in candidates if item.status in ACTIVE]
    exact = [item for item in active if _requests(item, job.id)]
    if exact:
        return result("indexing", exact[-1])
    if _newer_publication(job, syncs):
        return result("superseded")
    if active:
        return result("indexing", active[-1])
    finished = [item for item in candidates if item.status in FAILED]
    if finished:
        return result("index_failed", finished[-1])
    return result("not_requested")


def display_status(job: UpdateJob, indexing: dict) -> str:
    if job.status != "SUCCESS" or indexing["state"] == "not_applicable":
        return job.status
    return DISPLAY[indexing["state"]]


def derive_page(db: Session, jobs: list[UpdateJob]) -> dict[str, dict]:
    """``indexing`` for a page of sync jobs with one bounded query on index jobs."""
    published = [job for job in jobs if job.status == "SUCCESS" and job.repository_id]
    if not published:
        return {}
    repositories = sorted({job.repository_id for job in published})
    since = min((_utc(job.started_at) or _utc(job.queued_at)) for job in published)
    if db.bind is not None and db.bind.dialect.name == "sqlite":
        since = since.replace(tzinfo=None)  # SQLite stores naive UTC timestamps
    # An index job covering a publication prepared its snapshot after the sync job started.
    rows = list(db.scalars(select(IndexJob).where(
        or_(IndexJob.repository_id.in_(repositories), IndexJob.scope == "global"),
        or_(IndexJob.started_at.is_(None), IndexJob.started_at >= since),
    )).all())
    # latest publication per repository, so an older published sync is shown superseded.
    latest = dict(db.execute(select(UpdateJob.repository_id, func.max(UpdateJob.completed_at)).where(
        UpdateJob.repository_id.in_(repositories), UpdateJob.status == "SUCCESS").group_by(UpdateJob.repository_id)).all())
    syncs = [SimpleNamespace(id=f"latest:{repository}", repository_id=repository, status="SUCCESS", completed_at=completed)
             for repository, completed in latest.items() if completed is not None]
    return {job.id: derive(job, rows, syncs) for job in published}
