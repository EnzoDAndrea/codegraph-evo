# Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
from __future__ import annotations

import os
import secrets
from urllib.parse import urlsplit, urlunsplit

from fastapi import APIRouter, Depends, HTTPException, Query, Request, Response, status
from sqlalchemy import and_, or_, select, update
from sqlalchemy.exc import IntegrityError
from sqlalchemy.orm import Session

from .admin_api import (
    AdminContext, _audit, _decode_cursor, _encode_cursor, _find_repository, require_admin, require_csrf,
)
from .credential_key_check import verify_or_initialize_key_check
from .credentials import CredentialConfigurationError, CredentialEncryptionService
from .database import get_db
from .models import Repository, Webhook, new_id, utc_now
from .provider_api import (
    GitHubProvider, GitLabProvider, ProviderNetworkPolicy, ProviderOutcomeUnknown,
    ProviderRequestError, ProviderTransport, validate_callback,
)
from .schemas import WebhookCreateRequest, WebhookPageResponse, WebhookPatchRequest, WebhookResponse


router = APIRouter(prefix="/api/v1/webhooks", tags=["Webhooks"])


def _error(code: int, reason: str) -> HTTPException:
    return HTTPException(status_code=code, detail={"code": reason, "message": "Webhook operation failed"})


def _response(webhook: Webhook) -> WebhookResponse:
    return WebhookResponse(
        id=webhook.id,
        repository_id=webhook.repository_id,
        provider=webhook.provider,
        enabled=webhook.enabled,
        registration_status=webhook.registration_status,
        endpoint_url=webhook.endpoint_url,
        remote_webhook_id=webhook.remote_hook_id,
        secret_configured=True,
        last_registered_at=webhook.last_registered_at.isoformat() if webhook.last_registered_at else None,
    )


def _get_hook(db: Session, webhook_id: str) -> Webhook:
    webhook = db.get(Webhook, webhook_id)
    if webhook is None:
        raise _error(status.HTTP_404_NOT_FOUND, "WEBHOOK_NOT_FOUND")
    if webhook.provider == "github_public":
        raise _error(422, "PROVIDER_OPERATION_UNSUPPORTED")
    return webhook


def _provider_for(repository: Repository, token: str | None):
    from urllib.parse import urlsplit

    hostname = urlsplit(repository.repository_url).hostname or ""
    hosts = {item.strip() for item in os.getenv("PROVIDER_ALLOWED_HOSTS", "").split(",") if item.strip()}
    networks = {item.strip() for item in os.getenv("PROVIDER_ALLOWED_NETWORKS", "").split(",") if item.strip()}
    policy = ProviderNetworkPolicy(hosts, networks)
    if repository.provider in {"github", "github_public"}:
        if hostname != "github.com":
            raise _error(status.HTTP_422_UNPROCESSABLE_ENTITY, "PROVIDER_HOST_INVALID")
        return GitHubProvider("https://api.github.com", None if repository.provider == "github_public" else token, ProviderTransport(policy))
    if hostname not in policy.allowed_hosts:
        raise _error(status.HTTP_503_SERVICE_UNAVAILABLE, "PROVIDER_HOST_NOT_ALLOWED")
    base_url = f"https://{hostname}"
    if repository.provider == "gitlab":
        return GitLabProvider(base_url + "/api/v4", token, ProviderTransport(policy))
    if repository.provider == "github_enterprise":
        return GitHubProvider(base_url + "/api/v3", token, ProviderTransport(policy))
    raise _error(status.HTTP_422_UNPROCESSABLE_ENTITY, "PROVIDER_UNSUPPORTED")


def _provider_token(repository: Repository, encryption: CredentialEncryptionService) -> str:
    credential = next((row for row in repository.credentials if row.is_active), None)
    if credential is None or credential.key_version != encryption.key_version:
        raise _error(status.HTTP_409_CONFLICT, "PROVIDER_CREDENTIAL_REQUIRED")
    return encryption.decrypt(
        credential_id=credential.id, provider=credential.provider, credential_type=credential.credential_type,
        ciphertext=credential.encrypted_value, nonce=credential.nonce,
        encrypted_dek=credential.encrypted_dek, dek_nonce=credential.dek_nonce,
    )


def _endpoint(provider: str, webhook_id: str) -> str:
    configured = os.getenv("WEBHOOK_PUBLIC_BASE_URL", "")
    parsed = urlsplit(configured)
    if parsed.path not in ("", "/") or parsed.query or parsed.fragment:
        raise _error(status.HTTP_503_SERVICE_UNAVAILABLE, "WEBHOOK_BASE_UNAVAILABLE")
    endpoint = urlunsplit((parsed.scheme, parsed.netloc, f"/webhooks/{provider}/{webhook_id}", "", ""))
    try:
        validate_callback(endpoint)
    except ValueError:
        raise _error(status.HTTP_503_SERVICE_UNAVAILABLE, "WEBHOOK_BASE_UNAVAILABLE") from None
    return endpoint


def _project_id(repository: Repository) -> str:
    return repository.remote_repository_id or f"{repository.owner}/{repository.name}"


async def _list_provider_hooks(provider, repository: Repository) -> list[dict]:
    if repository.provider == "gitlab":
        return await provider.list_hooks(_project_id(repository))
    return await provider.list_hooks(repository.owner, repository.name)


async def _update_provider_hook(provider, repository: Repository, webhook: Webhook, secret: str) -> None:
    if repository.provider == "gitlab":
        await provider.update_hook(_project_id(repository), webhook.remote_hook_id, webhook.endpoint_url, secret, False)
    else:
        await provider.update_hook(
            repository.owner, repository.name, webhook.remote_hook_id, webhook.endpoint_url, secret, False,
        )


async def _apply_pending_rotation(webhook: Webhook, repository: Repository, provider) -> None:
    encryption = CredentialEncryptionService.from_environment()
    secret = encryption.decrypt(
        credential_id=webhook.secret_credential_id, provider=webhook.provider,
        credential_type="WEBHOOK_SECRET", ciphertext=webhook.encrypted_secret, nonce=webhook.nonce,
        encrypted_dek=webhook.encrypted_dek, dek_nonce=webhook.dek_nonce,
    )
    await _update_provider_hook(provider, repository, webhook, secret)
    webhook.registration_status = "DISABLED"
    webhook.pending_operation = None
    webhook.last_registered_at = utc_now()


async def _reconcile_remote_state(
    webhook: Webhook, repository: Repository, provider, remote_hooks: list[dict],
) -> None:
    matching = [item for item in remote_hooks if item["url"] == webhook.endpoint_url]
    if len(matching) > 1:
        raise _error(status.HTTP_409_CONFLICT, "WEBHOOK_RECONCILIATION_AMBIGUOUS")
    if webhook.pending_operation == "ROTATE":
        if not matching or matching[0]["id"] != webhook.remote_hook_id:
            raise _error(status.HTTP_409_CONFLICT, "WEBHOOK_RECONCILIATION_AMBIGUOUS")
        try:
            await _apply_pending_rotation(webhook, repository, provider)
        except ProviderOutcomeUnknown:
            raise _error(status.HTTP_503_SERVICE_UNAVAILABLE, "WEBHOOK_RECONCILIATION_REQUIRED") from None
        except (CredentialConfigurationError, ProviderRequestError, ValueError):
            raise _error(status.HTTP_502_BAD_GATEWAY, "WEBHOOK_ROTATION_FAILED") from None
        return
    webhook.remote_hook_id = matching[0]["id"] if matching else None
    webhook.registration_status = "DISABLED" if matching else "NOT_REGISTERED"
    webhook.pending_operation = None
    if matching:
        webhook.last_registered_at = utc_now()


@router.post("", status_code=status.HTTP_201_CREATED, response_model=WebhookResponse)
def create_webhook(
    body: WebhookCreateRequest,
    request: Request,
    context: AdminContext = Depends(require_csrf),
    db: Session = Depends(get_db),
):
    repository = _find_repository(db, body.repository_id)
    if repository.provider == "github_public" or body.provider.value == "github_public":
        raise _error(422, "PROVIDER_OPERATION_UNSUPPORTED")
    if repository.provider != body.provider.value:
        raise _error(status.HTTP_422_UNPROCESSABLE_ENTITY, "WEBHOOK_PROVIDER_MISMATCH")
    webhook_id = new_id()
    endpoint = _endpoint(repository.provider, webhook_id)
    try:
        encryption = CredentialEncryptionService.from_environment()
        verify_or_initialize_key_check(db, encryption, allow_initialize=True)
        encrypted = encryption.encrypt(repository.provider, "WEBHOOK_SECRET", secrets.token_urlsafe(32))
    except CredentialConfigurationError:
        raise _error(status.HTTP_503_SERVICE_UNAVAILABLE, "CREDENTIAL_KEY_UNAVAILABLE") from None
    webhook = Webhook(
        id=webhook_id,
        repository_id=repository.id,
        provider=repository.provider,
        endpoint_url=endpoint,
        enabled=body.enabled,
        secret_credential_id=encrypted.credential_id,
        encrypted_secret=encrypted.ciphertext,
        nonce=encrypted.nonce,
        encrypted_dek=encrypted.encrypted_dek,
        dek_nonce=encrypted.dek_nonce,
        key_version=encrypted.key_version,
    )
    db.add(webhook)
    try:
        db.flush()
        _audit(db, request, action="webhook.create", resource_type="webhook", resource_id=webhook.id, actor=context.user)
        db.commit()
    except IntegrityError:
        db.rollback()
        raise _error(status.HTTP_409_CONFLICT, "WEBHOOK_ALREADY_EXISTS") from None
    return _response(webhook)


@router.get("/{webhook_id}", response_model=WebhookResponse)
def get_webhook(webhook_id: str, _context: AdminContext = Depends(require_admin), db: Session = Depends(get_db)):
    return _response(_get_hook(db, webhook_id))


@router.get("", response_model=WebhookPageResponse)
def list_webhooks(
    limit: int = Query(default=50, ge=1, le=200), cursor: str | None = None,
    _context: AdminContext = Depends(require_admin), db: Session = Depends(get_db),
):
    statement = select(Webhook)
    if cursor:
        created_at, webhook_id = _decode_cursor(cursor)
        statement = statement.where(or_(
            Webhook.created_at > created_at,
            and_(Webhook.created_at == created_at, Webhook.id > webhook_id),
        ))
    hooks = list(db.scalars(statement.order_by(Webhook.created_at, Webhook.id).limit(limit + 1)).all())
    page = hooks[:limit]
    return WebhookPageResponse(
        items=[_response(hook) for hook in page],
        next_cursor=_encode_cursor(page[-1]) if len(hooks) > limit else None,
    )


@router.patch("/{webhook_id}", response_model=WebhookResponse)
def update_webhook(
    webhook_id: str, body: WebhookPatchRequest, request: Request,
    context: AdminContext = Depends(require_csrf), db: Session = Depends(get_db),
):
    webhook = _get_hook(db, webhook_id)
    if webhook.registration_status == "NEEDS_RECONCILIATION":
        raise _error(status.HTTP_409_CONFLICT, "WEBHOOK_RECONCILIATION_REQUIRED")
    webhook.enabled = body.enabled
    _audit(db, request, action="webhook.update", resource_type="webhook", resource_id=webhook.id, actor=context.user)
    db.commit()
    return _response(webhook)


@router.delete("/{webhook_id}", status_code=status.HTTP_204_NO_CONTENT)
def delete_webhook(
    webhook_id: str, request: Request, context: AdminContext = Depends(require_csrf),
    db: Session = Depends(get_db),
):
    webhook = _get_hook(db, webhook_id)
    if webhook.remote_hook_id or webhook.registration_status == "NEEDS_RECONCILIATION":
        raise _error(status.HTTP_409_CONFLICT, "WEBHOOK_UNREGISTER_REQUIRED")
    _audit(db, request, action="webhook.delete", resource_type="webhook", resource_id=webhook.id, actor=context.user)
    db.delete(webhook)
    db.commit()
    return Response(status_code=status.HTTP_204_NO_CONTENT)


@router.post("/{webhook_id}/register", response_model=WebhookResponse)
async def register_webhook(
    webhook_id: str,
    request: Request,
    context: AdminContext = Depends(require_csrf),
    db: Session = Depends(get_db),
):
    webhook = _get_hook(db, webhook_id)
    if webhook.registration_status == "NEEDS_RECONCILIATION":
        raise _error(status.HTTP_409_CONFLICT, "WEBHOOK_RECONCILIATION_REQUIRED")
    if webhook.remote_hook_id:
        return _response(webhook)
    repository = _find_repository(db, webhook.repository_id)
    if not webhook.enabled or not repository.enabled:
        raise _error(status.HTTP_409_CONFLICT, "WEBHOOK_DISABLED")
    try:
        validate_callback(webhook.endpoint_url)
        encryption = CredentialEncryptionService.from_environment()
        verify_or_initialize_key_check(db, encryption, allow_initialize=False)
        token = _provider_token(repository, encryption)
        secret = encryption.decrypt(
            credential_id=webhook.secret_credential_id, provider=webhook.provider,
            credential_type="WEBHOOK_SECRET", ciphertext=webhook.encrypted_secret, nonce=webhook.nonce,
            encrypted_dek=webhook.encrypted_dek, dek_nonce=webhook.dek_nonce,
        )
        provider = _provider_for(repository, token)
    except (CredentialConfigurationError, ValueError):
        raise _error(status.HTTP_503_SERVICE_UNAVAILABLE, "WEBHOOK_CONFIGURATION_UNAVAILABLE") from None

    claim = db.execute(update(Webhook).where(
        Webhook.id == webhook.id, Webhook.registration_status == webhook.registration_status,
        Webhook.remote_hook_id.is_(None),
    ).values(registration_status="NEEDS_RECONCILIATION"))
    if claim.rowcount != 1:
        db.rollback()
        raise _error(status.HTTP_409_CONFLICT, "WEBHOOK_RECONCILIATION_REQUIRED")
    db.commit()
    try:
        if repository.provider == "gitlab":
            project_id = repository.remote_repository_id or f"{repository.owner}/{repository.name}"
            remote_id = await provider.create_hook(project_id, webhook.endpoint_url, secret)
        else:
            remote_id = await provider.create_hook(repository.owner, repository.name, webhook.endpoint_url, secret)
    except ProviderOutcomeUnknown:
        raise _error(status.HTTP_503_SERVICE_UNAVAILABLE, "WEBHOOK_RECONCILIATION_REQUIRED") from None
    except ProviderRequestError:
        webhook.registration_status = "ERROR"
        db.commit()
        raise _error(status.HTTP_502_BAD_GATEWAY, "PROVIDER_REGISTRATION_FAILED") from None

    webhook.remote_hook_id = remote_id
    webhook.registration_status = "DISABLED"
    webhook.last_registered_at = utc_now()
    _audit(db, request, action="webhook.register", resource_type="webhook", resource_id=webhook.id, actor=context.user)
    db.commit()
    return _response(webhook)


@router.post("/{webhook_id}/reconcile", response_model=WebhookResponse)
async def reconcile_webhook(
    webhook_id: str,
    request: Request,
    context: AdminContext = Depends(require_csrf),
    db: Session = Depends(get_db),
):
    webhook = _get_hook(db, webhook_id)
    if webhook.registration_status != "NEEDS_RECONCILIATION":
        raise _error(status.HTTP_409_CONFLICT, "WEBHOOK_RECONCILIATION_NOT_REQUIRED")
    repository = _find_repository(db, webhook.repository_id)
    try:
        encryption = CredentialEncryptionService.from_environment()
        verify_or_initialize_key_check(db, encryption, allow_initialize=False)
        provider = _provider_for(repository, _provider_token(repository, encryption))
        remote_hooks = await _list_provider_hooks(provider, repository)
    except (CredentialConfigurationError, ProviderRequestError, ValueError):
        raise _error(status.HTTP_503_SERVICE_UNAVAILABLE, "WEBHOOK_RECONCILIATION_UNAVAILABLE") from None
    await _reconcile_remote_state(webhook, repository, provider, remote_hooks)
    _audit(db, request, action="webhook.reconcile", resource_type="webhook", resource_id=webhook.id, actor=context.user)
    db.commit()
    return _response(webhook)


@router.post("/{webhook_id}/unregister", response_model=WebhookResponse)
async def unregister_webhook(
    webhook_id: str, request: Request, context: AdminContext = Depends(require_csrf),
    db: Session = Depends(get_db),
):
    webhook = _get_hook(db, webhook_id)
    if webhook.registration_status == "NEEDS_RECONCILIATION":
        raise _error(status.HTTP_409_CONFLICT, "WEBHOOK_RECONCILIATION_REQUIRED")
    if not webhook.remote_hook_id:
        return _response(webhook)
    repository = _find_repository(db, webhook.repository_id)
    try:
        encryption = CredentialEncryptionService.from_environment()
        verify_or_initialize_key_check(db, encryption, allow_initialize=False)
        provider = _provider_for(repository, _provider_token(repository, encryption))
    except (CredentialConfigurationError, ValueError):
        raise _error(status.HTTP_503_SERVICE_UNAVAILABLE, "WEBHOOK_CONFIGURATION_UNAVAILABLE") from None
    claim = db.execute(update(Webhook).where(
        Webhook.id == webhook.id, Webhook.registration_status == webhook.registration_status,
        Webhook.remote_hook_id == webhook.remote_hook_id,
    ).values(registration_status="NEEDS_RECONCILIATION"))
    if claim.rowcount != 1:
        db.rollback()
        raise _error(status.HTTP_409_CONFLICT, "WEBHOOK_RECONCILIATION_REQUIRED")
    db.commit()
    try:
        if repository.provider == "gitlab":
            project_id = repository.remote_repository_id or f"{repository.owner}/{repository.name}"
            await provider.delete_hook(project_id, webhook.remote_hook_id)
        else:
            await provider.delete_hook(repository.owner, repository.name, webhook.remote_hook_id)
    except ProviderOutcomeUnknown:
        raise _error(status.HTTP_503_SERVICE_UNAVAILABLE, "WEBHOOK_RECONCILIATION_REQUIRED") from None
    except ProviderRequestError as exc:
        if str(exc) != "PROVIDER_NOT_FOUND":
            webhook.registration_status = "ERROR"
            db.commit()
            raise _error(status.HTTP_502_BAD_GATEWAY, "PROVIDER_UNREGISTRATION_FAILED") from None
    webhook.remote_hook_id = None
    webhook.registration_status = "NOT_REGISTERED"
    _audit(db, request, action="webhook.unregister", resource_type="webhook", resource_id=webhook.id, actor=context.user)
    db.commit()
    return _response(webhook)


@router.post("/{webhook_id}/rotate-secret", response_model=WebhookResponse)
async def rotate_webhook_secret(
    webhook_id: str, request: Request, context: AdminContext = Depends(require_csrf),
    db: Session = Depends(get_db),
):
    webhook = _get_hook(db, webhook_id)
    if webhook.registration_status == "NEEDS_RECONCILIATION" or webhook.pending_operation is not None:
        raise _error(status.HTTP_409_CONFLICT, "WEBHOOK_RECONCILIATION_REQUIRED")
    if not webhook.remote_hook_id or webhook.registration_status != "DISABLED":
        raise _error(status.HTTP_409_CONFLICT, "WEBHOOK_NOT_REGISTERED")
    repository = _find_repository(db, webhook.repository_id)
    try:
        encryption = CredentialEncryptionService.from_environment()
        verify_or_initialize_key_check(db, encryption, allow_initialize=False)
        token = _provider_token(repository, encryption)
        provider = _provider_for(repository, token)
        validate_callback(webhook.endpoint_url)
        secret = secrets.token_urlsafe(32)
        encrypted = encryption.encrypt(webhook.provider, "WEBHOOK_SECRET", secret)
    except (CredentialConfigurationError, ValueError):
        raise _error(status.HTTP_503_SERVICE_UNAVAILABLE, "WEBHOOK_CONFIGURATION_UNAVAILABLE") from None

    previous_secret = (
        webhook.secret_credential_id, webhook.encrypted_secret, webhook.nonce,
        webhook.encrypted_dek, webhook.dek_nonce, webhook.key_version,
    )
    prior_status = webhook.registration_status
    claim = db.execute(update(Webhook).where(
        Webhook.id == webhook.id,
        Webhook.registration_status == prior_status,
        Webhook.remote_hook_id == webhook.remote_hook_id,
        Webhook.pending_operation.is_(None),
    ).values(
        registration_status="NEEDS_RECONCILIATION", pending_operation="ROTATE",
        secret_credential_id=encrypted.credential_id, encrypted_secret=encrypted.ciphertext,
        nonce=encrypted.nonce, encrypted_dek=encrypted.encrypted_dek,
        dek_nonce=encrypted.dek_nonce, key_version=encrypted.key_version,
    ))
    if claim.rowcount != 1:
        db.rollback()
        raise _error(status.HTTP_409_CONFLICT, "WEBHOOK_RECONCILIATION_REQUIRED")
    db.commit()
    try:
        await _update_provider_hook(provider, repository, webhook, secret)
    except ProviderOutcomeUnknown:
        raise _error(status.HTTP_503_SERVICE_UNAVAILABLE, "WEBHOOK_RECONCILIATION_REQUIRED") from None
    except ProviderRequestError as exc:
        (
            webhook.secret_credential_id, webhook.encrypted_secret, webhook.nonce,
            webhook.encrypted_dek, webhook.dek_nonce, webhook.key_version,
        ) = previous_secret
        if str(exc) == "PROVIDER_NOT_FOUND":
            webhook.remote_hook_id = None
            webhook.registration_status = "NOT_REGISTERED"
        else:
            webhook.registration_status = "DISABLED"
        webhook.pending_operation = None
        db.commit()
        raise _error(status.HTTP_502_BAD_GATEWAY, "WEBHOOK_ROTATION_FAILED") from None

    webhook.registration_status = "DISABLED"
    webhook.pending_operation = None
    webhook.last_registered_at = utc_now()
    _audit(db, request, action="webhook.rotate_secret", resource_type="webhook", resource_id=webhook.id, actor=context.user)
    db.commit()
    return _response(webhook)


@router.post("/{webhook_id}/test")
async def test_webhook(
    webhook_id: str, _context: AdminContext = Depends(require_csrf), db: Session = Depends(get_db),
):
    webhook = _get_hook(db, webhook_id)
    if not webhook.remote_hook_id or webhook.registration_status == "NEEDS_RECONCILIATION":
        raise _error(status.HTTP_409_CONFLICT, "WEBHOOK_NOT_REGISTERED")
    repository = _find_repository(db, webhook.repository_id)
    try:
        encryption = CredentialEncryptionService.from_environment()
        verify_or_initialize_key_check(db, encryption, allow_initialize=False)
        provider = _provider_for(repository, _provider_token(repository, encryption))
        if repository.provider == "gitlab":
            project_id = repository.remote_repository_id or f"{repository.owner}/{repository.name}"
            metadata = await provider.get_hook(project_id, webhook.remote_hook_id)
        else:
            metadata = await provider.get_hook(repository.owner, repository.name, webhook.remote_hook_id)
    except (CredentialConfigurationError, ProviderRequestError, ValueError):
        return {"success": False, "checkedAt": utc_now().isoformat(), "errorCode": "PROVIDER_TEST_FAILED"}
    if (
        metadata.get("id") != webhook.remote_hook_id
        or metadata.get("url") != webhook.endpoint_url
        or metadata.get("active")
    ):
        return {"success": False, "checkedAt": utc_now().isoformat(), "errorCode": "PROVIDER_TEST_FAILED"}
    return {"success": True, "checkedAt": utc_now().isoformat(), "errorCode": None}