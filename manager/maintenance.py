# Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
"""M11 conservative retention; all deletes in a singleton PostgreSQL transaction."""
from datetime import timedelta
from sqlalchemy import delete, exists, or_, select, text
from sqlalchemy.orm import Session
from .models import (AdminIdempotencyRequest, AdminSession, AuditEvent, ProjectVersion,
                     ReindexOutbox, UpdateJob, WebhookDedupeKey, WebhookEvent, WorkspacePublishIntent, utc_now)
from .operations import event, positive, registry

TERMINAL = ('SUCCESS', 'FAILED', 'CANCELLED')


def purge(engine, now=None):
    now = now or utc_now()
    removed = {}
    with Session(engine) as db:
        if engine.dialect.name != 'postgresql':
            raise RuntimeError('Maintenance requires PostgreSQL')
        if not db.scalar(text('SELECT pg_try_advisory_xact_lock(1128743211)')):
            return {}
        protected = [exists(select(model.id).where(model.job_id == UpdateJob.id))
                     for model in (ProjectVersion, WorkspacePublishIntent, ReindexOutbox)]
        rules = (
            (UpdateJob, UpdateJob.id, (UpdateJob.expires_at < now, UpdateJob.status.in_(TERMINAL),
                                      UpdateJob.lease_expires_at.is_(None), *[~item for item in protected])),
            (WebhookEvent, WebhookEvent.id, (WebhookEvent.expires_at < now,
                ~exists(select(UpdateJob.id).where(UpdateJob.webhook_event_id == WebhookEvent.id,
                                                   UpdateJob.status.not_in(TERMINAL))))),
            (WebhookDedupeKey, WebhookDedupeKey.idempotency_key, (WebhookDedupeKey.expires_at < now,
                ~exists(select(UpdateJob.id).where(UpdateJob.id == WebhookDedupeKey.job_id,
                                                   UpdateJob.status.not_in(TERMINAL))))),
            (AuditEvent, AuditEvent.id, (AuditEvent.expires_at < now,)),
            (AdminSession, AdminSession.id, (or_(AdminSession.expires_at < now,
                AdminSession.revoked_at.is_not(None), AdminSession.last_used_at < now-timedelta(minutes=15)),)),
            (AdminIdempotencyRequest, AdminIdempotencyRequest.idempotency_hash,
             (AdminIdempotencyRequest.expires_at < now,)),
        )
        for model, key, predicates in rules:
            ids = db.scalars(select(key).where(*predicates).order_by(key).limit(500).with_for_update(skip_locked=True)).all()
            if ids:
                db.execute(delete(model).where(key.in_(ids)))
            removed[model.__tablename__] = len(ids)
        db.commit()
    registry.inc('retention_removed_total', amount=sum(removed.values()))
    event('retention_batch_completed', state='SUCCESS')
    return removed


def run_scheduler(engine, stop):
    interval = positive('MAINTENANCE_INTERVAL_SECONDS', 3600)
    while not stop.is_set():
        try:
            purge(engine)
        except Exception:
            event('retention_batch_deferred', error_code='MAINTENANCE_UNAVAILABLE')
        stop.wait(interval)
