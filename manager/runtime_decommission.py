# Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
"""drain requests and purge only validated repository UUID roots."""
import os
from pathlib import Path
import shutil
import stat

from sqlalchemy import delete, or_, select, update

from .models import ApplicationSetting, IndexJob, Repository, RuntimeAdmissionSlot, UpdateJob
from .repository_runtime import repository_id
from .runtime_provisioning_status import status_key
from . import models


def deleted_runtime_requests(db):
    if db.get_bind().dialect.name not in {"postgresql", "sqlite"}:
        raise ValueError("RUNTIME_DATABASE_UNSUPPORTED")
    values = list(db.scalars(select(Repository.id).where(Repository.deleted_at.is_not(None))
                             .order_by(Repository.deleted_at, Repository.id)))
    return [value for value in values if not (row := db.get(ApplicationSetting, status_key(value)))
            or row.value.get("stage") != "decommissioned"]


# the job states of a deleted repository that no worker holds
UNLEASED_UPDATE_STATES = ("QUEUED", "WAITING_RETRY")


def cancel_deleted_repository_jobs(db, value, now=None):
    """the queued or waiting jobs of a deleted repository can never run (no worker claims a
    repository without an active runtime) and would block its drain forever: Git jobs end `CANCELLED`, queued index jobs
    `FAILED`, both with `REPOSITORY_DELETED`, and the admission slots they hold are released. Jobs under a lease are
    left to their worker and the lease reconciliation. Called by the DELETE and before every drain check (repositories
    deleted by an earlier version). Returns the number of cancelled jobs; the caller commits."""
    value = repository_id(value)
    repository = db.get(Repository, value)
    if not repository or repository.deleted_at is None:
        return 0
    from .models import utc_now
    now = now or utc_now()
    cancelled = []
    for job in db.scalars(select(UpdateJob).where(UpdateJob.repository_id == value,
                                                  UpdateJob.status.in_(UNLEASED_UPDATE_STATES),
                                                  UpdateJob.lease_expires_at.is_(None)).with_for_update()).all():
        job.status = "CANCELLED"
        job.error_code = "REPOSITORY_DELETED"
        job.error_message = "The repository was deleted"
        job.completed_at = job.updated_at = now
        job.lease_owner = job.lease_token_hash = job.heartbeat_at = None
        cancelled.append(job.id)
    for job in db.scalars(select(IndexJob).where(IndexJob.repository_id == value, IndexJob.status == "QUEUED",
                                                 IndexJob.lease_expires_at.is_(None)).with_for_update()).all():
        job.status = "FAILED"
        job.error_code = "REPOSITORY_DELETED"
        job.error_message = "The repository was deleted"
        job.completed_at = job.updated_at = now
        cancelled.append(job.id)
    if cancelled:
        for slot in db.scalars(select(RuntimeAdmissionSlot).where(
                RuntimeAdmissionSlot.job_id.in_(cancelled)).with_for_update()).all():
            slot.repository_id = slot.job_id = slot.owner = slot.token_hash = None
            slot.heartbeat_at = slot.lease_expires_at = None
    return len(cancelled)


def require_drained(db, value):
    value = repository_id(value)
    repository = db.get(Repository, value)
    if not repository or repository.deleted_at is None:
        raise ValueError("REPOSITORY_NOT_DELETED")
    # jobs left queued by the deletion (or by an earlier version) do not block the drain
    if cancel_deleted_repository_jobs(db, value):
        db.commit()
    # Expired leases still need application reconciliation; never free a fenced
    # slot or remove storage underneath an owner based solely on wall-clock time.
    git = db.scalar(select(UpdateJob.id).where(UpdateJob.repository_id == value,
                                               UpdateJob.lease_expires_at.is_not(None)).limit(1))
    index = db.scalar(select(IndexJob.id).where(IndexJob.repository_id == value,
        or_(IndexJob.lease_expires_at.is_not(None), IndexJob.status.in_(["RUNNING", "RECONCILING"]))).limit(1))
    slot = db.scalar(select(RuntimeAdmissionSlot.kind).where(
        RuntimeAdmissionSlot.repository_id == value).limit(1))
    intent = db.scalar(select(models.WorkspacePublishIntent.id).where(
        models.WorkspacePublishIntent.repository_id == value,
        models.WorkspacePublishIntent.status != "COMPLETED").limit(1))
    outbox = db.scalar(select(models.ReindexOutbox.id).where(
        models.ReindexOutbox.repository_id == value,
        models.ReindexOutbox.status == "PENDING").limit(1))
    finalizing = db.scalar(select(UpdateJob.id).where(UpdateJob.repository_id == value,
        UpdateJob.status == "REINDEX_REQUESTED").limit(1))
    if git or index or slot or intent or outbox or finalizing:
        raise ValueError("RUNTIME_DRAIN_PENDING")


def purge_uuid_root(base, value):
    """fd-relative, symlink-safe removal. The trusted base itself is never deleted."""
    value = repository_id(value)
    base = Path(base)
    if not base.is_absolute() or base == Path("/") or not shutil.rmtree.avoids_symlink_attacks:
        raise ValueError("RUNTIME_PURGE_PATH_INVALID")
    try:
        descriptor = os.open(base, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    except FileNotFoundError:
        return
    try:
        try:
            metadata = os.stat(value, dir_fd=descriptor, follow_symlinks=False)
        except FileNotFoundError:
            return
        if not stat.S_ISDIR(metadata.st_mode):
            raise ValueError("RUNTIME_PURGE_PATH_INVALID")
        shutil.rmtree(value, dir_fd=descriptor)
    finally:
        os.close(descriptor)


def purge_repository_records(db, value):
    """Purge scoped payload/metadata transactionally; retain minimal fencing UUID."""
    require_drained(db, value)
    job_ids = list(db.scalars(select(UpdateJob.id).where(UpdateJob.repository_id == value)))
    index_ids = list(db.scalars(select(IndexJob.id).where(IndexJob.repository_id == value)))
    resource_ids = [value, *job_ids, *index_ids]
    for model in (models.Webhook, models.ProviderCredential, models.ProjectVersion):
        resource_ids.extend(db.scalars(select(model.id).where(model.repository_id == value)))
    db.execute(delete(models.AdminIdempotencyRequest).where(
        models.AdminIdempotencyRequest.resource_id.in_(resource_ids)))
    for model in (models.IndexJobLog, models.IndexJobObservation):
        db.execute(delete(model).where(model.job_id.in_(index_ids)))
    db.execute(delete(models.WebhookDedupeKey).where(models.WebhookDedupeKey.job_id.in_(job_ids)))
    for model in (models.ReindexOutbox, models.WorkspacePublishIntent):
        db.execute(delete(model).where(model.repository_id == value))
    db.execute(update(models.ProjectVersion).where(models.ProjectVersion.repository_id == value)
               .values(previous_version_id=None))
    for model in (models.ProjectVersion, models.RepositoryIndexTarget, models.RepositoryResourceObservation,
                  IndexJob, UpdateJob, models.WebhookEvent, models.Webhook, models.ProviderCredential):
        db.execute(delete(model).where(model.repository_id == value))
    # Historical audit details may contain paths/metadata. Keep only the delete audit.
    db.execute(delete(models.AuditEvent).where(models.AuditEvent.resource_id.in_(resource_ids),
        ~((models.AuditEvent.resource_id == value) & (models.AuditEvent.action == "repository.delete"))))
    db.execute(update(models.AuditEvent).where(models.AuditEvent.resource_id == value).values(details={}))
    repository = db.get(Repository, value)
    repository.project_name = "deleted-" + value
    repository.display_name = "Deleted repository"
    repository.provider = "manual"
    for name in ("repository_url", "remote_repository_id", "owner", "name", "target_branch",
                 "current_commit_sha", "previous_commit_sha", "last_received_commit_sha", "last_synchronized_at"):
        setattr(repository, name, None)
    runtime = db.get(models.RepositoryRuntime, value)
    if runtime:
        runtime.state = "tombstoned"
    db.commit()
