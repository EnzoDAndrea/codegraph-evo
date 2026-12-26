# Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
"""explicit per-repository context and durable admission.

No environment mutation, container provisioning, or implicit global fallback.
Expired slots are deliberately not free: their operation must be reconciled.
"""
from contextlib import contextmanager
from contextvars import ContextVar
import hashlib
import os
from pathlib import Path
from uuid import UUID

from sqlalchemy import select, func

from .models import ApplicationSetting, Repository, RepositoryIndexTarget, RepositoryRuntime, RuntimeAdmissionSlot, UpdateJob, utc_now

_repository = ContextVar("codegraph_repository", default=None)


def repository_mode():
    mode = os.getenv("INDEX_RUNTIME_MODE", "legacy")
    if mode not in {"legacy", "repository"}:
        raise ValueError("INDEX_RUNTIME_MODE_INVALID")
    return mode == "repository"


def preflight_runtime_mode(db):
    """Persist the installation mode; never infer or mix incompatible owners."""
    expected = "repository" if repository_mode() else "legacy"
    if db.get_bind().dialect.name == "postgresql":
        db.scalar(select(func.pg_advisory_xact_lock(740028)))
    setting = db.get(ApplicationSetting, "index.runtime.mode")
    if setting is not None and setting.value.get("mode") != expected:
        raise ValueError("INDEX_RUNTIME_MODE_MISMATCH")
    if setting is None:
        db.add(ApplicationSetting(key="index.runtime.mode", value={"mode": expected}))
        db.flush()


def current_repository():
    return _repository.get()


def repository_id(value):
    try:
        if str(UUID(value)) == value:
            return value
    except (ValueError, TypeError, AttributeError):
        pass
    raise ValueError("REPOSITORY_REQUIRED")


@contextmanager
def repository_scope(value):
    token = _repository.set(repository_id(value))
    try:
        yield
    finally:
        _repository.reset(token)


def scoped_root(root, value=None):
    value = value or current_repository()
    if value is None:
        return Path(root)
    path = Path(root) / repository_id(value)
    if path.is_symlink():
        raise ValueError("REPOSITORY_SCOPE_CONFLICT")
    return path


def lock_key(value, purpose="target"):
    return int.from_bytes(hashlib.sha256(f"{purpose}:{repository_id(value)}".encode()).digest()[:8], "big") & (2**63-1)


def scoped_target(db, value, refs, model):
    value = repository_id(value)
    if db.get_bind().dialect.name == "postgresql":
        db.scalar(select(func.pg_advisory_xact_lock(lock_key(value))))
    target = db.scalar(select(RepositoryIndexTarget).where(RepositoryIndexTarget.repository_id == value).with_for_update())
    refs = [item for item in refs if item["repositoryId"] == value]
    fingerprint = hashlib.sha256(__import__("json").dumps([refs, model], sort_keys=True, separators=(",", ":")).encode()).hexdigest()
    if target is None:
        target = RepositoryIndexTarget(repository_id=value, snapshots=refs, fingerprint=fingerprint,
                                       expected_model=model, available_at=utc_now())
        db.add(target)
        db.flush()
    elif target.fingerprint != fingerprint:
        if target.expected_model != model or target.baseline_model != model or not target.snapshots:
            target.full_required = True
        target.revision += 1
        target.snapshots, target.fingerprint, target.expected_model = refs, fingerprint, model
        target.job_id = target.fulfilled_revision = None
        target.retry_count, target.available_at = 0, utc_now()
        db.flush()
    return target


def ready_repository(db, value):
    runtime = db.get(RepositoryRuntime, repository_id(value))
    return runtime is not None and runtime.state == "active"


def acquire_slot(db, kind, job, limit):
    if not 1 <= limit <= 64:
        raise ValueError("RUNTIME_CAPACITY_INVALID")
    if db.get_bind().dialect.name == "postgresql":
        key = int.from_bytes(hashlib.sha256(f"admission:{kind}".encode()).digest()[:8], "big") & (2**63-1)
        db.scalar(select(func.pg_advisory_xact_lock(key)))
    for number in range(1, limit + 1):
        slot = db.scalar(select(RuntimeAdmissionSlot).where(RuntimeAdmissionSlot.kind == kind,
                         RuntimeAdmissionSlot.slot == number).with_for_update())
        if slot is None:
            slot = RuntimeAdmissionSlot(kind=kind, slot=number)
            db.add(slot)
            db.flush()
        if slot.job_id not in (None, job.id):
            continue
        if slot.job_id is None:
            slot.epoch += 1
        slot.repository_id, slot.job_id = job.repository_id, job.id
        slot.owner, slot.token_hash = job.lease_owner, job.lease_token_hash
        slot.lease_expires_at, slot.heartbeat_at = job.lease_expires_at, job.heartbeat_at
        return slot
    return None


def release_idle_git_slots(db):
    """The Git admission slots no running job needs: a terminal job (`CANCELLED` too), a job
    queued or waiting for its retry without a lease, or a missing one (an idle job never blocks
    the other repositories). An expired uncertain lease keeps its slot until the worker reconciles it. The caller
    commits; returns the number released."""
    released = 0
    for slot in db.scalars(select(RuntimeAdmissionSlot).where(
            RuntimeAdmissionSlot.kind == "git", RuntimeAdmissionSlot.job_id.is_not(None)).with_for_update()).all():
        job = db.get(UpdateJob, slot.job_id)
        if job is None or job.status in {"SUCCESS", "FAILED", "CANCELLED"} or (
                job.status in {"QUEUED", "WAITING_RETRY"} and job.lease_expires_at is None):
            slot.repository_id = slot.job_id = slot.owner = slot.token_hash = None
            slot.heartbeat_at = slot.lease_expires_at = None
            released += 1
    return released


def release_slot(db, kind, job):
    slot = db.scalar(select(RuntimeAdmissionSlot).where(RuntimeAdmissionSlot.kind == kind,
                     RuntimeAdmissionSlot.job_id == job.id).with_for_update())
    if slot and slot.token_hash == job.lease_token_hash:
        slot.repository_id = slot.job_id = slot.owner = slot.token_hash = None
        slot.lease_expires_at = slot.heartbeat_at = None


def tombstone_runtime(db, value):
    import fcntl
    import json
    import tempfile
    value=repository_id(value)
    runtime=db.scalar(select(RepositoryRuntime).where(
        RepositoryRuntime.repository_id == value).with_for_update())
    if runtime is None:
        return
    root=scoped_root(os.getenv("PROJECTS_ROOT","/projects"),value)
    descriptor=os.open(root/".publish.lock",os.O_RDONLY|os.O_NOFOLLOW)
    quiesce_token = None
    tombstoned = False
    try:
        directory=scoped_root(os.getenv("SIGNAL_DIR","/signals"),value)
        directory.mkdir(parents=True,exist_ok=True)
        try:
            fcntl.flock(descriptor,fcntl.LOCK_EX|fcntl.LOCK_NB)
        except BlockingIOError:
            from .codegraph_control import request_codegraph_quiescence
            quiesce_token=request_codegraph_quiescence(directory,60,release_on_timeout=False)
            fcntl.flock(descriptor,fcntl.LOCK_EX|fcntl.LOCK_NB)
        temporary, name=tempfile.mkstemp(prefix=".tombstone-",dir=directory)
        try:
            with os.fdopen(temporary,"w") as stream:
                json.dump(dict(repositoryId=value,routingEpoch=runtime.routing_epoch+1),stream)
                stream.flush();os.fsync(stream.fileno())
            os.replace(name,directory/"runtime-tombstone.json")
            directory_fd=os.open(directory,os.O_RDONLY|os.O_DIRECTORY|os.O_NOFOLLOW)
            try:
                os.fsync(directory_fd)
            finally:
                os.close(directory_fd)
        finally:
            Path(name).unlink(missing_ok=True)
        runtime.state="tombstoned"
        runtime.routing_epoch+=1
        runtime.updated_at=utc_now()
        tombstoned = True
    finally:
        os.close(descriptor)
        if tombstoned and quiesce_token is not None:
            from .codegraph_control import release_codegraph_quiescence
            release_codegraph_quiescence(directory,quiesce_token)


def name_releasing(db, project_name):
    """in global mode a deleted repository keeps its name until the git-worker released its workspace."""
    if repository_mode():
        return False
    return db.scalar(select(Repository.id).where(
        Repository.project_name == project_name, Repository.deleted_at.is_not(None),
        Repository.workspace_released_at.is_(None),
    ).limit(1)) is not None
