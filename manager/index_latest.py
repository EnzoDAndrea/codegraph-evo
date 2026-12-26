# Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
"""Durable desired publication snapshot; no filesystem or MCP mutations here."""
from __future__ import annotations

import hashlib
import json
import os

from sqlalchemy import select, func
from sqlalchemy.orm import Session

from .models import IndexJob, IndexLatestTarget, ProjectVersion, Repository, utc_now

LATEST_LOCK = 0x434742303232
MODELS = {"graph-only", "bge-small", "jina-code-v2", "granite-97m", "embeddings_small"}


def latest_refs(db: Session) -> list[dict]:
    rows = db.execute(select(Repository.id, ProjectVersion).join(
        ProjectVersion, ProjectVersion.repository_id == Repository.id,
    ).where(Repository.deleted_at.is_(None)).order_by(Repository.id, ProjectVersion.generation.desc())).all()
    refs = []
    seen = set()
    for repository_id, version in rows:
        if repository_id in seen:
            continue
        seen.add(repository_id)
        refs.append({"repositoryId": repository_id, "jobId": version.job_id,
                     "publishGeneration": version.generation, "commitSha": version.commit_sha,
                     "manifestDigest": version.manifest_digest})
    return refs


def target_fingerprint(refs: list, model: str | None) -> str:
    return hashlib.sha256(json.dumps([refs, model], sort_keys=True, separators=(",", ":")).encode()).hexdigest()


def sync_latest_target(db: Session) -> IndexLatestTarget:
    from .repository_runtime import current_repository, scoped_target
    repository = current_repository()
    if repository:
        model = os.getenv("CODEGRAPH_EXPECTED_MODEL", "")
        return scoped_target(db, repository, latest_refs(db), model if model in MODELS else None)
    # Also serializes creation on installations using metadata.create_all in tests.
    if db.get_bind().dialect.name == "postgresql":
        db.scalar(select(func.pg_advisory_xact_lock(LATEST_LOCK)))
    target = db.scalar(select(IndexLatestTarget).where(IndexLatestTarget.slot == 1).with_for_update())
    refs = latest_refs(db)
    configured = os.getenv("CODEGRAPH_EXPECTED_MODEL", "")
    model = configured if configured in MODELS else None
    fingerprint = target_fingerprint(refs, model)
    if target is None:
        target = IndexLatestTarget(slot=1, revision=1, snapshots=refs, fingerprint=fingerprint,
                                   expected_model=model, available_at=utc_now(), retry_count=0)
        db.add(target)
        db.flush()
    elif target.fingerprint != fingerprint:
        new_repository = bool({item["repositoryId"] for item in refs}
                              - {item["repositoryId"] for item in target.snapshots})
        if new_repository or target.expected_model != model or target.baseline_model != model:
            target.full_required = True
        target.revision += 1
        target.snapshots = refs
        target.fingerprint = fingerprint
        target.expected_model = model
        target.job_id = None
        target.fulfilled_revision = None
        target.retry_count = 0
        target.available_at = utc_now()
        db.flush()
    return target


def snapshots_match(target: IndexLatestTarget, snapshots: list | None, model: str | None) -> bool:
    if snapshots is None or model != target.expected_model:
        return False
    identity = [{key: item.get(key) for key in ("repositoryId", "jobId", "publishGeneration", "commitSha")}
                for item in snapshots]
    expected = [{key: item[key] for key in ("repositoryId", "jobId", "publishGeneration", "commitSha")}
                for item in target.snapshots]
    return identity == expected


def require_full_before_publication(db: Session) -> IndexLatestTarget:
    """Fence the policy before quiesce, in the PREPARED intent transaction."""
    target = sync_latest_target(db)
    from .repository_runtime import current_repository
    repository = current_repository()
    unfinished_full = db.scalar(select(IndexJob.id).where(
        IndexJob.repository_id == repository,
        IndexJob.mode == "rebuild", IndexJob.status.in_(("QUEUED", "RUNNING", "RECONCILING")),
    ).limit(1))
    if unfinished_full is not None or target.baseline_model != target.expected_model:
        target.full_required = True
    if target.full_required:
        target.fulfilled_revision = None
    db.flush()
    return target
