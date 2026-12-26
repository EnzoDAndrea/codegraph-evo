# Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
"""bound publisher instances and independent recovery loops."""
import logging
from pathlib import Path

from sqlalchemy import and_, or_, select
from sqlalchemy.orm import Session

from .models import RepositoryRuntime, UpdateJob, WorkspacePublishIntent, ReindexOutbox
from .repository_runtime import release_idle_git_slots, repository_scope, scoped_root
from .workspace_publisher import WorkspacePublisher, WorkspaceLeaseLost


class RepositoryPublisherRouter:
    def __init__(self, engine, projects_root, signal_dir, **options):
        self.engine, self.projects_root, self.signal_dir = engine, Path(projects_root), Path(signal_dir)
        self.options = options

    def bound(self, value):
        return WorkspacePublisher(self.engine, scoped_root(self.projects_root, value),
                                  scoped_root(self.signal_dir, value), repository_id=value, **self.options)

    def publish(self, lease, staging):
        with Session(self.engine) as db:
            job = db.get(UpdateJob, lease.job_id)
            if job is None or job.repository_id is None:
                raise WorkspaceLeaseLost("REPOSITORY_SCOPE_CONFLICT")
            value = job.repository_id
        with repository_scope(value):
            return self.bound(value).publish(lease, staging)

    def reconcile_pending(self):
        with Session(self.engine) as db:
            pending_intent = select(WorkspacePublishIntent.id).where(
                WorkspacePublishIntent.repository_id == RepositoryRuntime.repository_id,
                WorkspacePublishIntent.status != "COMPLETED").exists()
            pending_outbox = select(ReindexOutbox.id).where(
                ReindexOutbox.repository_id == RepositoryRuntime.repository_id,
                ReindexOutbox.status == "PENDING").exists()
            finalizing = select(UpdateJob.id).where(
                UpdateJob.repository_id == RepositoryRuntime.repository_id,
                UpdateJob.status == "REINDEX_REQUESTED").exists()
            ids = db.scalars(select(RepositoryRuntime.repository_id).where(
                or_(RepositoryRuntime.state == "active", and_(RepositoryRuntime.state == "tombstoned",
                    or_(pending_intent, pending_outbox, finalizing)))).order_by(RepositoryRuntime.repository_id)).all()
        for value in ids:
            try:
                with Session(self.engine) as db:
                    runtime = db.scalar(select(RepositoryRuntime).where(
                        RepositoryRuntime.repository_id == value).with_for_update())
                    if runtime is None or runtime.state not in {"active", "tombstoned"}:
                        continue
                    if runtime.state == "tombstoned" and not db.scalar(select(
                            or_(pending_intent, pending_outbox, finalizing)).select_from(
                                RepositoryRuntime).where(RepositoryRuntime.repository_id == value)):
                        continue
                    with repository_scope(value):
                        self.bound(value).reconcile_pending()
            except Exception:
                logging.getLogger(__name__).warning("Repository publish recovery deferred repository_id=%s", value)
        # A terminal Git operation releases admission; an expired uncertain one
        # remains occupied until the publisher/worker has reconciled it.
        with Session(self.engine) as db:
            release_idle_git_slots(db)
            db.commit()

    def has_pending_notifications(self):
        # FIFO blocks A on its unfinished Git head. Pending A never stops B.
        return False
