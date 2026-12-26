# Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
from __future__ import annotations

import hashlib
import hmac
import json
import math
import re
import threading
import time
import uuid
from collections import OrderedDict
from datetime import timedelta
from typing import Annotated

from fastapi import APIRouter, Depends, HTTPException, Request, status
from sqlalchemy import select
from sqlalchemy.dialects.postgresql import insert as postgresql_insert
from sqlalchemy.dialects.sqlite import insert as sqlite_insert
from sqlalchemy.exc import SQLAlchemyError
from sqlalchemy.orm import Session

from .operations import retention_days, dedupe_days, event as log_event, registry
from .credentials import CredentialConfigurationError, CredentialEncryptionService, CredentialIntegrityError
from .database import get_db
from .models import AuditEvent, Repository, UpdateJob, Webhook, WebhookDedupeKey, WebhookEvent, new_id, utc_now


router = APIRouter(tags=["Webhooks"])
DbSession = Annotated[Session, Depends(get_db)]
MAX_BODY_BYTES = 5 * 1024 * 1024
RATE_BURST = 20
RATE_REFILL_PER_SECOND = 1.0
_rate_buckets: OrderedDict[str, tuple[float, float]] = OrderedDict()
_rate_buckets_lock = threading.Lock()
_SHA_RE = re.compile(r"^[0-9a-fA-F]{40}(?:[0-9a-fA-F]{24})?$")


def _error(code: int, message: str, *, headers: dict[str, str] | None = None) -> HTTPException:
    return HTTPException(status_code=code, detail={"code": message, "message": message}, headers=headers)


def _consume_rate_token(webhook_id: str) -> None:
    now = time.monotonic()
    with _rate_buckets_lock:
        tokens, last_updated = _rate_buckets.pop(webhook_id, (float(RATE_BURST), now))
        tokens = min(float(RATE_BURST), tokens + (now - last_updated) * RATE_REFILL_PER_SECOND)
        if tokens < 1.0:
            _rate_buckets[webhook_id] = (tokens, now)
            retry_after = max(1, math.ceil((1.0 - tokens) / RATE_REFILL_PER_SECOND))
            raise _error(
                status.HTTP_429_TOO_MANY_REQUESTS,
                "WEBHOOK_RATE_LIMITED",
                headers={"Retry-After": str(retry_after)},
            )
        _rate_buckets[webhook_id] = (tokens - 1.0, now)
        while len(_rate_buckets) > 4096:
            _rate_buckets.popitem(last=False)


async def _read_limited_body(request: Request) -> bytes:
    length = request.headers.get("content-length")
    if length:
        try:
            if int(length) > MAX_BODY_BYTES:
                raise _error(status.HTTP_413_CONTENT_TOO_LARGE, "WEBHOOK_BODY_TOO_LARGE")
        except ValueError:
            raise _error(status.HTTP_400_BAD_REQUEST, "WEBHOOK_CONTENT_LENGTH_INVALID") from None
    if request.headers.get("content-type", "").split(";", maxsplit=1)[0].strip().casefold() != "application/json":
        raise _error(status.HTTP_400_BAD_REQUEST, "WEBHOOK_CONTENT_TYPE_INVALID")
    body = bytearray()
    async for chunk in request.stream():
        if len(body) + len(chunk) > MAX_BODY_BYTES:
            raise _error(status.HTTP_413_CONTENT_TOO_LARGE, "WEBHOOK_BODY_TOO_LARGE")
        body.extend(chunk)
    return bytes(body)


def _verify_secret(provider: str, request: Request, raw_body: bytes, secret: str) -> None:
    if provider == "github":
        supplied = request.headers.get("X-Hub-Signature-256", "")
        if not re.fullmatch(r"sha256=[0-9a-fA-F]{64}", supplied):
            raise _error(status.HTTP_401_UNAUTHORIZED, "WEBHOOK_SIGNATURE_INVALID")
        expected = "sha256=" + hmac.new(secret.encode("utf-8"), raw_body, hashlib.sha256).hexdigest()
        if not hmac.compare_digest(supplied.lower(), expected):
            raise _error(status.HTTP_401_UNAUTHORIZED, "WEBHOOK_SIGNATURE_INVALID")
        if not request.headers.get("X-GitHub-Delivery"):
            raise _error(status.HTTP_400_BAD_REQUEST, "WEBHOOK_DELIVERY_ID_REQUIRED")
    else:
        supplied = request.headers.get("X-Gitlab-Token", "")
        if not hmac.compare_digest(supplied.encode("utf-8"), secret.encode("utf-8")):
            raise _error(status.HTTP_401_UNAUTHORIZED, "WEBHOOK_TOKEN_INVALID")


def _payload_object(raw_body: bytes) -> dict:
    try:
        payload = json.loads(raw_body)
    except (UnicodeDecodeError, json.JSONDecodeError):
        raise _error(status.HTTP_400_BAD_REQUEST, "WEBHOOK_JSON_INVALID") from None
    if not isinstance(payload, dict):
        raise _error(status.HTTP_400_BAD_REQUEST, "WEBHOOK_PAYLOAD_INVALID")
    return payload


def _text(value, *, maximum: int = 512) -> str | None:
    if not isinstance(value, (str, int)) or isinstance(value, bool):
        return None
    result = str(value)
    return result if result and len(result) <= maximum else None


def _normalize_fields(
    event_type: str,
    delivery_id: str | None,
    remote_id: str | None,
    repository_name: str | None,
    ref: str | None,
    commit_sha: str | None,
    deleted: bool,
) -> dict:
    if not event_type:
        raise _error(status.HTTP_400_BAD_REQUEST, "WEBHOOK_EVENT_TYPE_REQUIRED")
    if delivery_id is not None and (not delivery_id or len(delivery_id) > 255):
        raise _error(status.HTTP_400_BAD_REQUEST, "WEBHOOK_DELIVERY_ID_INVALID")
    is_push = event_type in ("push", "Push Hook")
    if not is_push:
        return {
            "event_type": event_type[:128], "delivery_id": delivery_id, "remote_repository_id": remote_id,
            "repository_name": repository_name, "ref": ref, "branch": None, "commit_sha": None,
            "deleted": False, "is_push": False,
        }
    if not remote_id or not repository_name or not ref or not commit_sha:
        raise _error(status.HTTP_400_BAD_REQUEST, "WEBHOOK_PUSH_FIELDS_INVALID")
    if len(ref) > 512 or len(repository_name) > 401 or not _SHA_RE.fullmatch(commit_sha):
        raise _error(status.HTTP_400_BAD_REQUEST, "WEBHOOK_PUSH_FIELDS_INVALID")
    branch = ref[len("refs/heads/"):] if ref.startswith("refs/heads/") else None
    if branch is not None and len(branch) > 255:
        raise _error(status.HTTP_400_BAD_REQUEST, "WEBHOOK_BRANCH_INVALID")
    return {
        "event_type": event_type, "delivery_id": delivery_id, "remote_repository_id": remote_id,
        "repository_name": repository_name, "ref": ref, "branch": branch, "commit_sha": commit_sha.lower(),
        "deleted": deleted, "is_push": True,
    }


def _normalize_github_payload(request: Request, payload: dict) -> dict:
    repository = payload.get("repository")
    repository = repository if isinstance(repository, dict) else {}
    return _normalize_fields(
        request.headers.get("X-GitHub-Event", ""),
        request.headers.get("X-GitHub-Delivery"),
        _text(repository.get("id"), maximum=255),
        _text(repository.get("full_name"), maximum=401),
        _text(payload.get("ref")),
        _text(payload.get("after"), maximum=64),
        payload.get("deleted") is True,
    )


def _normalize_gitlab_payload(request: Request, payload: dict) -> dict:
    project = payload.get("project")
    project = project if isinstance(project, dict) else {}
    event_type = request.headers.get("X-Gitlab-Event", "")
    commit_sha = _text(payload.get("after"), maximum=64)
    checkout_sha = _text(payload.get("checkout_sha"), maximum=64)
    if event_type == "Push Hook" and checkout_sha and commit_sha and checkout_sha.casefold() != commit_sha.casefold():
        raise _error(status.HTTP_400_BAD_REQUEST, "WEBHOOK_SHA_MISMATCH")
    return _normalize_fields(
        event_type,
        request.headers.get("X-Gitlab-Webhook-UUID"),
        _text(project.get("id"), maximum=255),
        _text(project.get("path_with_namespace"), maximum=401),
        _text(payload.get("ref")),
        commit_sha,
        False,
    )


def _normalize_payload(provider: str, request: Request, payload: dict) -> dict:
    if provider == "github":
        return _normalize_github_payload(request, payload)
    return _normalize_gitlab_payload(request, payload)


def _repository_matches(repository: Repository, remote_id: str | None, repository_name: str | None) -> bool:
    expected_name = f"{repository.owner}/{repository.name}".casefold()
    if not repository_name or repository_name.casefold() != expected_name:
        return False
    return repository.remote_repository_id is None or remote_id == repository.remote_repository_id


def _idempotency_key(provider: str, normalized: dict) -> str:
    repo_identity = normalized["remote_repository_id"] or normalized["repository_name"] or "unknown"
    if normalized["delivery_id"]:
        parts = (provider, repo_identity, normalized["delivery_id"])
    else:
        parts = (
            provider, repo_identity, normalized["event_type"], normalized["ref"] or "",
            normalized["commit_sha"] or "",
        )
    return hashlib.sha256("\0".join(parts).encode("utf-8")).hexdigest()


def _insert_dedupe_key(db: Session, values: dict) -> bool:
    dialect = db.get_bind().dialect.name
    if dialect == "sqlite":
        statement = sqlite_insert(WebhookDedupeKey).values(**values).on_conflict_do_nothing(
            index_elements=[WebhookDedupeKey.idempotency_key],
        )
    elif dialect == "postgresql":
        statement = postgresql_insert(WebhookDedupeKey).values(**values).on_conflict_do_nothing(
            index_elements=[WebhookDedupeKey.idempotency_key],
        )
    else:
        raise SQLAlchemyError("Unsupported database dialect")
    return db.execute(statement.returning(WebhookDedupeKey.idempotency_key)).scalar_one_or_none() is not None


def _load_webhook(db: Session, provider: str, webhook_id: str) -> tuple[Webhook, Repository]:
    try:
        uuid.UUID(webhook_id)
    except ValueError:
        raise _error(status.HTTP_404_NOT_FOUND, "WEBHOOK_NOT_FOUND") from None

    webhook = db.get(Webhook, webhook_id)
    if webhook is None or webhook.provider != provider or not webhook.enabled:
        raise _error(status.HTTP_404_NOT_FOUND, "WEBHOOK_NOT_FOUND")
    repository = db.get(Repository, webhook.repository_id)
    if repository is None or not repository.enabled:
        raise _error(status.HTTP_404_NOT_FOUND, "WEBHOOK_NOT_FOUND")
    return webhook, repository


def _decrypt_webhook_secret(db: Session, webhook: Webhook) -> str:
    try:
        encryption = CredentialEncryptionService.from_environment()
        return encryption.decrypt(
            credential_id=webhook.secret_credential_id,
            provider=webhook.provider,
            credential_type="WEBHOOK_SECRET",
            ciphertext=webhook.encrypted_secret,
            nonce=webhook.nonce,
            encrypted_dek=webhook.encrypted_dek,
            dek_nonce=webhook.dek_nonce,
        )
    except (CredentialConfigurationError, CredentialIntegrityError, ValueError):
        db.rollback()
        raise _error(status.HTTP_503_SERVICE_UNAVAILABLE, "WEBHOOK_CONFIGURATION_UNAVAILABLE") from None


def _classify_event(normalized: dict, repository: Repository) -> tuple[str, str | None]:
    if not normalized["is_push"]:
        return "IGNORED", "UNSUPPORTED_EVENT"
    if not _repository_matches(repository, normalized["remote_repository_id"], normalized["repository_name"]):
        return "IGNORED", "REPOSITORY_MISMATCH"
    if normalized["branch"] != repository.target_branch:
        return "IGNORED", "BRANCH_MISMATCH"
    if normalized["deleted"] or set(normalized["commit_sha"]) == {"0"}:
        return "IGNORED", "BRANCH_DELETED"
    if not repository.automatic_update_enabled:
        return "IGNORED", "AUTO_UPDATE_DISABLED"
    return "ACCEPTED", None


def _duplicate_receipt(
    db: Session,
    webhook: Webhook,
    idempotency_key: str,
    payload_digest: str,
    correlation_id: str,
    now,
) -> dict:
    existing = db.get(WebhookDedupeKey, idempotency_key)
    if existing is None:
        db.rollback()
        raise _error(status.HTTP_503_SERVICE_UNAVAILABLE, "WEBHOOK_PERSISTENCE_UNAVAILABLE")
    if existing.payload_digest != payload_digest:
        db.add(AuditEvent(
            action="webhook.delivery_payload_mismatch",
            resource_type="webhook",
            resource_id=webhook.id,
            outcome="SECURITY_EVENT",
            correlation_id=correlation_id,
            details={"reasonCode": "DELIVERY_ID_PAYLOAD_MISMATCH"},
            expires_at=now + timedelta(days=retention_days()),
        ))
        db.commit()
    else:
        db.rollback()
    receipt = {
        "eventId": existing.event_id,
        "disposition": "DUPLICATE",
        "correlationId": correlation_id,
    }
    if existing.job_id:
        receipt["jobId"] = existing.job_id
    return receipt


def _persist_event(
    db: Session,
    webhook: Webhook,
    repository: Repository,
    provider: str,
    normalized: dict,
    disposition: str,
    reason_code: str | None,
    correlation_id: str,
    payload_digest: str,
    now,
) -> dict:
    event_id = new_id()
    job_id = new_id() if disposition == "ACCEPTED" else None
    event = WebhookEvent(
        id=event_id,
        webhook_id=webhook.id,
        repository_id=repository.id,
        provider=provider,
        remote_repository_id=normalized["remote_repository_id"],
        delivery_id=normalized["delivery_id"],
        event_type=normalized["event_type"],
        ref=normalized["ref"],
        branch=normalized["branch"],
        commit_sha=normalized["commit_sha"],
        payload_digest=payload_digest,
        validation_status="VALID",
        disposition=disposition,
        reason_code=reason_code,
        correlation_id=correlation_id,
        received_at=now,
        expires_at=now + timedelta(days=retention_days()),
    )
    dedupe_values = {
        "idempotency_key": _idempotency_key(provider, normalized),
        "payload_digest": payload_digest,
        "event_id": event_id,
        "job_id": job_id,
        "created_at": now,
        "expires_at": now + timedelta(days=dedupe_days()),
    }
    if not _insert_dedupe_key(db, dedupe_values):
        return _duplicate_receipt(
            db, webhook, dedupe_values["idempotency_key"], payload_digest, correlation_id, now,
        )
    db.add(event)
    db.flush()
    if job_id:
        db.add(UpdateJob(
            id=job_id,
            repository_id=repository.id,
            webhook_event_id=event_id,
            source="WEBHOOK",
            branch=normalized["branch"],
            requested_commit_sha=normalized["commit_sha"],
            status="QUEUED",
            attempt=0,
            max_attempts=4,
            available_at=now,
            correlation_id=correlation_id,
            queued_at=now,
            created_at=now,
            updated_at=now,
            expires_at=now + timedelta(days=retention_days()),
        ))
    db.commit()
    log_event('webhook_committed', correlation_id=correlation_id, event_id=event_id,
          job_id=job_id or '', repository_id=repository.id, state=disposition)
    if job_id:
        registry.inc('update_jobs_total', provider=provider, source='WEBHOOK')
    receipt = {"eventId": event_id, "disposition": disposition, "correlationId": correlation_id}
    if job_id:
        receipt["jobId"] = job_id
    return receipt


async def _receive(provider: str, webhook_id: str, request: Request, db: Session) -> dict:
    try:
        webhook, repository = _load_webhook(db, provider, webhook_id)
    except SQLAlchemyError:
        db.rollback()
        raise _error(status.HTTP_503_SERVICE_UNAVAILABLE, "WEBHOOK_PERSISTENCE_UNAVAILABLE") from None

    _consume_rate_token(webhook.id)
    raw_body = await _read_limited_body(request)
    secret = _decrypt_webhook_secret(db, webhook)
    _verify_secret(provider, request, raw_body, secret)
    payload = _payload_object(raw_body)
    normalized = _normalize_payload(provider, request, payload)
    now = utc_now()
    correlation_id = getattr(request.state, "correlation_id", uuid.uuid4().hex)
    digest = hashlib.sha256(raw_body).hexdigest()
    disposition, reason_code = _classify_event(normalized, repository)
    try:
        return _persist_event(
            db, webhook, repository, provider, normalized, disposition, reason_code, correlation_id, digest, now,
        )
    except HTTPException:
        raise
    except SQLAlchemyError:
        db.rollback()
        raise _error(status.HTTP_503_SERVICE_UNAVAILABLE, "WEBHOOK_PERSISTENCE_UNAVAILABLE") from None

@router.post("/webhooks/github/{webhook_id}", status_code=status.HTTP_202_ACCEPTED)
async def receive_github_webhook(
    webhook_id: str, request: Request, db: DbSession,
):
    return await _receive("github", webhook_id, request, db)


@router.post("/webhooks/gitlab/{webhook_id}", status_code=status.HTTP_202_ACCEPTED)
async def receive_gitlab_webhook(
    webhook_id: str, request: Request, db: DbSession,
):
    return await _receive("gitlab", webhook_id, request, db)
