# Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
from __future__ import annotations

import base64
import hmac
import os
import re
import threading
import time
import uuid
from collections import defaultdict, deque
from dataclasses import dataclass
from datetime import datetime, timedelta, timezone
from typing import Deque
from urllib.parse import urlsplit

from fastapi import APIRouter, Depends, Header, HTTPException, Query, Request, Response, status
from sqlalchemy import and_, func, or_, select, text
from sqlalchemy.exc import IntegrityError
from sqlalchemy.orm import Session

from .operations import retention_days, dedupe_days, event, registry, client_address
from .auth import (
    constant_time_token_match,
    create_csrf_token,
    create_session_token,
    digest_token,
    hash_password,
    normalize_username,
    utc_now,
    verify_password,
)
from .credentials import (
    CredentialConfigurationError,
    CredentialEncryptionService,
)
from .credential_key_check import verify_or_initialize_key_check
from .database import get_db
from .models import AdminSession, AdminUser, AuditEvent, ProviderCredential, Repository
from .schemas import (
    AdminBootstrapRequest,
    AdminLoginRequest,
    AdminSessionResponse,
    CsrfResponse,
    CredentialStatusResponse,
    CredentialWriteRequest,
    Provider,
    RepositoryCreateRequest,
    RepositoryPageResponse,
    RepositoryPatchRequest,
    RepositoryResponse,
)


router = APIRouter(prefix="/api/v1")
SESSION_COOKIE = "codegraph_session"
# configurable admin session lifetime (defaults 24 hours absolute, 8 hours idle).
SESSION_DEFAULT_TTL_HOURS = 24
SESSION_DEFAULT_IDLE_MINUTES = 8 * 60


def session_lifetime() -> tuple[int, int]:
    """(absolute TTL, idle TTL) in seconds; invalid configuration raises ValueError (the manager does not start)."""
    def positive(name: str, default: int) -> int:
        value = int(os.getenv(name, str(default)).strip())
        if value <= 0:
            raise ValueError(f"{name} must be a positive integer")
        return value
    absolute = positive("ADMIN_SESSION_TTL_HOURS", SESSION_DEFAULT_TTL_HOURS) * 3600
    idle = positive("ADMIN_SESSION_IDLE_MINUTES", SESSION_DEFAULT_IDLE_MINUTES) * 60
    if idle > absolute:
        raise ValueError("ADMIN_SESSION_IDLE_MINUTES must not exceed ADMIN_SESSION_TTL_HOURS")
    return absolute, idle
AUTH_RATE_LIMIT = 5
AUTH_RATE_WINDOW_SECONDS = 60
LOGIN_FAILURE_LIMIT = 5
LOGIN_FAILURE_WINDOW_SECONDS = 15 * 60
LOGIN_LOCKOUT_BASE_SECONDS = 15 * 60
LOGIN_LOCKOUT_MAX_SECONDS = 60 * 60
_attempts: dict[str, Deque[float]] = defaultdict(deque)
_login_failures: dict[str, Deque[float]] = defaultdict(deque)
_login_blocked_until: dict[str, float] = {}
_login_lockout_level: dict[str, int] = defaultdict(int)
_attempts_lock = threading.Lock()


@dataclass(frozen=True)
class AdminContext:
    user: AdminUser
    session: AdminSession


def _api_error(
    status_code: int,
    code: str,
    message: str,
    headers: dict[str, str] | None = None,
) -> HTTPException:
    return HTTPException(
        status_code=status_code,
        detail={"code": code, "message": message},
        headers=headers,
    )


def _rate_limit(request: Request, operation: str) -> None:
    client = client_address(request)
    now = time.monotonic()
    key = operation + ":" + client
    with _attempts_lock:
        attempts = _attempts[key]
        while attempts and now - attempts[0] >= AUTH_RATE_WINDOW_SECONDS:
            attempts.popleft()
        if len(attempts) >= AUTH_RATE_LIMIT:
            raise _api_error(status.HTTP_429_TOO_MANY_REQUESTS, "RATE_LIMITED", "Too many authentication attempts")
        attempts.append(now)


def _login_client_key(request: Request) -> str:
    return client_address(request)


def _check_login_lockout(request: Request) -> None:
    key = _login_client_key(request)
    now = time.monotonic()
    with _attempts_lock:
        blocked_until = _login_blocked_until.get(key, 0)
        if blocked_until > now:
            retry_after = max(1, int(blocked_until - now + 0.999))
            raise _api_error(
                status.HTTP_429_TOO_MANY_REQUESTS,
                "RATE_LIMITED",
                "Too many authentication attempts",
                headers={"Retry-After": str(retry_after)},
            )
        if blocked_until:
            _login_blocked_until.pop(key, None)
            _login_failures[key].clear()
        failures = _login_failures[key]
        while failures and now - failures[0] >= LOGIN_FAILURE_WINDOW_SECONDS:
            failures.popleft()


def _record_login_failure(request: Request) -> None:
    key = _login_client_key(request)
    now = time.monotonic()
    with _attempts_lock:
        failures = _login_failures[key]
        while failures and now - failures[0] >= LOGIN_FAILURE_WINDOW_SECONDS:
            failures.popleft()
        failures.append(now)
        if len(failures) >= LOGIN_FAILURE_LIMIT:
            level = _login_lockout_level[key]
            cooldown = min(LOGIN_LOCKOUT_BASE_SECONDS * (2 ** level), LOGIN_LOCKOUT_MAX_SECONDS)
            _login_blocked_until[key] = now + cooldown
            _login_lockout_level[key] = min(level + 1, 2)


def _clear_login_failures(request: Request) -> None:
    key = _login_client_key(request)
    with _attempts_lock:
        _login_failures.pop(key, None)
        _login_blocked_until.pop(key, None)
        _login_lockout_level.pop(key, None)


def _correlation_id(request: Request) -> str:
    return getattr(request.state, "correlation_id", str(uuid.uuid4()))


def _audit(
    db: Session,
    request: Request,
    *,
    action: str,
    resource_type: str,
    resource_id: str | None,
    actor: AdminUser | None,
    details: dict | None = None,
) -> None:
    db.add(AuditEvent(
        actor_id=actor.id if actor else None,
        actor_name=actor.username if actor else None,
        action=action,
        resource_type=resource_type,
        resource_id=resource_id,
        outcome="SUCCESS",
        correlation_id=_correlation_id(request),
        details=details or {},
        expires_at=utc_now() + timedelta(days=retention_days()),
    ))


def _session_response(user: AdminUser, expires_at: datetime) -> AdminSessionResponse:
    return AdminSessionResponse(
        user_id=user.id,
        username=user.username,
        role=user.role,
        expires_at=expires_at.isoformat(),
    )


def _cookie_secure() -> bool:
    return os.getenv("ADMIN_SESSION_SECURE", "true").strip().casefold() not in {"0", "false", "no"}


def _issue_session(db: Session, user: AdminUser, response: Response) -> AdminSessionResponse:
    raw_token = create_session_token()
    csrf_token = create_csrf_token(raw_token)
    ttl_seconds, _idle_seconds = session_lifetime()
    expires_at = utc_now() + timedelta(seconds=ttl_seconds)
    db.add(AdminSession(
        admin_user_id=user.id,
        token_digest=digest_token(raw_token),
        csrf_digest=digest_token(csrf_token),
        expires_at=expires_at,
        last_used_at=utc_now(),
    ))
    db.commit()
    response.set_cookie(
        SESSION_COOKIE,
        raw_token,
        max_age=ttl_seconds,
        httponly=True,
        secure=_cookie_secure(),
        samesite="strict",
        path="/api/v1",
    )
    return _session_response(user, expires_at)


def require_admin(request: Request, db: Session = Depends(get_db)) -> AdminContext:
    raw_token = request.cookies.get(SESSION_COOKIE)
    if not raw_token:
        raise _api_error(status.HTTP_401_UNAUTHORIZED, "UNAUTHENTICATED", "Authentication required")
    session = db.scalar(select(AdminSession).where(AdminSession.token_digest == digest_token(raw_token)))
    now = utc_now()
    if session is None or session.revoked_at is not None:
        raise _api_error(status.HTTP_401_UNAUTHORIZED, "UNAUTHENTICATED", "Authentication required")
    expires_at = session.expires_at
    if expires_at.tzinfo is None:
        expires_at = expires_at.replace(tzinfo=timezone.utc)
    last_used_at = session.last_used_at
    if last_used_at.tzinfo is None:
        last_used_at = last_used_at.replace(tzinfo=timezone.utc)
    if expires_at <= now or last_used_at + timedelta(seconds=session_lifetime()[1]) <= now:
        session.revoked_at = now
        db.commit()
        raise _api_error(status.HTTP_401_UNAUTHORIZED, "SESSION_EXPIRED", "Session expired")
    user = db.get(AdminUser, session.admin_user_id)
    if user is None or not user.enabled or user.role != "ADMIN":
        raise _api_error(status.HTTP_403_FORBIDDEN, "FORBIDDEN", "Administrator access required")
    request.state.admin_id = user.id
    session.last_used_at = now
    db.commit()
    return AdminContext(user=user, session=session)


def require_csrf(
    request: Request,
    context: AdminContext = Depends(require_admin),
) -> AdminContext:
    supplied = request.headers.get("X-CSRF-Token", "")
    if not supplied or not hmac.compare_digest(digest_token(supplied), context.session.csrf_digest):
        raise _api_error(status.HTTP_403_FORBIDDEN, "CSRF_VALIDATION_FAILED", "CSRF validation failed")
    return context


@router.post("/auth/bootstrap", status_code=status.HTTP_201_CREATED)
def bootstrap_admin(
    body: AdminBootstrapRequest,
    request: Request,
    x_admin_bootstrap_token: str | None = Header(default=None, alias="X-Admin-Bootstrap-Token"),
    db: Session = Depends(get_db),
):
    _rate_limit(request, "bootstrap")
    expected = os.getenv("ADMIN_BOOTSTRAP_TOKEN", "")
    if not expected:
        raise _api_error(status.HTTP_503_SERVICE_UNAVAILABLE, "BOOTSTRAP_NOT_CONFIGURED", "Administrator bootstrap is not configured")
    if not x_admin_bootstrap_token or not constant_time_token_match(expected, x_admin_bootstrap_token):
        raise _api_error(status.HTTP_401_UNAUTHORIZED, "BOOTSTRAP_TOKEN_INVALID", "Bootstrap authorization failed")
    if db.scalar(select(func.count()).select_from(AdminUser)):
        raise _api_error(status.HTTP_409_CONFLICT, "ADMIN_ALREADY_BOOTSTRAPPED", "Administrator bootstrap is disabled")

    username = normalize_username(body.username)
    user = AdminUser(username=username, password_hash=hash_password(body.password.get_secret_value()))
    db.add(user)
    try:
        db.flush()
        _audit(db, request, action="admin.bootstrap", resource_type="admin_user", resource_id=user.id, actor=user)
        db.commit()
    except IntegrityError as exc:
        db.rollback()
        raise _api_error(status.HTTP_409_CONFLICT, "ADMIN_ALREADY_BOOTSTRAPPED", "Administrator bootstrap is disabled") from exc
    return {"userId": user.id, "username": user.username, "role": user.role}


@router.post("/auth/session")
def login_admin(
    body: AdminLoginRequest,
    request: Request,
    response: Response,
    db: Session = Depends(get_db),
):
    _check_login_lockout(request)
    user = db.scalar(select(AdminUser).where(AdminUser.username == normalize_username(body.username)))
    password = body.password.get_secret_value()
    if user is None or not user.enabled or not verify_password(user.password_hash, password):
        _record_login_failure(request)
        raise _api_error(status.HTTP_401_UNAUTHORIZED, "INVALID_CREDENTIALS", "Invalid username or password")
    _clear_login_failures(request)
    user.last_login_at = utc_now()
    db.flush()
    _audit(db, request, action="admin.login", resource_type="admin_user", resource_id=user.id, actor=user)
    db.commit()
    return _issue_session(db, user, response)


@router.get("/auth/session", response_model=AdminSessionResponse)
def get_admin_session(context: AdminContext = Depends(require_admin)):
    return _session_response(context.user, context.session.expires_at)


@router.get("/auth/csrf", response_model=CsrfResponse)
def get_csrf_token(
    request: Request,
    context: AdminContext = Depends(require_admin),
    db: Session = Depends(get_db),
):
    raw_session_token = request.cookies[SESSION_COOKIE]
    token = create_csrf_token(raw_session_token)
    token_digest = digest_token(token)
    if not hmac.compare_digest(token_digest, context.session.csrf_digest):
        context.session.csrf_digest = token_digest
        db.commit()
    return CsrfResponse(csrf_token=token)


@router.delete("/auth/session", status_code=status.HTTP_204_NO_CONTENT)
def logout_admin(
    response: Response,
    context: AdminContext = Depends(require_csrf),
    db: Session = Depends(get_db),
):
    context.session.revoked_at = utc_now()
    db.commit()
    response.delete_cookie(SESSION_COOKIE, path="/api/v1", secure=_cookie_secure(), httponly=True, samesite="strict")


def _encode_cursor(repository: Repository) -> str:
    raw = repository.created_at.isoformat() + "|" + repository.id
    return base64.urlsafe_b64encode(raw.encode("utf-8")).decode("ascii").rstrip("=")


def _decode_cursor(cursor: str) -> tuple[datetime, str]:
    try:
        decoded = base64.urlsafe_b64decode(cursor + "=" * (-len(cursor) % 4)).decode("utf-8")
        timestamp, repository_id = decoded.rsplit("|", 1)
        created_at = datetime.fromisoformat(timestamp)
        if created_at.tzinfo is None:
            created_at = created_at.replace(tzinfo=timezone.utc)
        return created_at, repository_id
    except (ValueError, UnicodeDecodeError) as exc:
        raise _api_error(status.HTTP_400_BAD_REQUEST, "INVALID_CURSOR", "Invalid pagination cursor") from exc


def _credential_status(repository: Repository) -> CredentialStatusResponse:
    active = next((credential for credential in repository.credentials if credential.is_active), None)
    return CredentialStatusResponse(
        credential_configured=active is not None,
        credential_type=active.credential_type if active else None,
        masked_value=active.masked_value if active else None,
        last_updated_at=active.created_at.isoformat() if active else None,
    )


def _repository_response(repository: Repository) -> RepositoryResponse:
    return RepositoryResponse(
        id=repository.id,
        project_name=repository.project_name,
        display_name=repository.display_name,
        provider=repository.provider,
        repository_url=repository.repository_url,
        owner=repository.owner,
        name=repository.name,
        target_branch=repository.target_branch,
        workspace_directory=repository.project_name,
        enabled=repository.enabled,
        automatic_update_enabled=repository.automatic_update_enabled,
        status=repository.status,
        deployed_commit_sha=repository.current_commit_sha,
        previous_deployed_commit_sha=repository.previous_commit_sha,
        latest_webhook_commit_sha=repository.last_received_commit_sha,
        credential=_credential_status(repository),
        last_synchronized_at=repository.last_synchronized_at.isoformat() if repository.last_synchronized_at else None,
        created_at=repository.created_at.isoformat(),
        updated_at=repository.updated_at.isoformat(),
    )


@router.get("/repositories", response_model=RepositoryPageResponse)
def list_repositories(
    limit: int = Query(default=50, ge=1, le=200),
    cursor: str | None = None,
    _context: AdminContext = Depends(require_admin),
    db: Session = Depends(get_db),
):
    statement = select(Repository).where(Repository.deleted_at.is_(None))
    if cursor:
        created_at, repository_id = _decode_cursor(cursor)
        statement = statement.where(
            or_(
                Repository.created_at > created_at,
                and_(Repository.created_at == created_at, Repository.id > repository_id),
            )
        )
    repositories = list(
        db.scalars(
            statement.order_by(Repository.created_at, Repository.id).limit(limit + 1)
        ).all()
    )
    has_next = len(repositories) > limit
    page = repositories[:limit]
    return RepositoryPageResponse(
        items=[_repository_response(repository) for repository in page],
        next_cursor=_encode_cursor(page[-1]) if has_next and page else None,
    )


@router.post("/repositories", status_code=status.HTTP_201_CREATED, response_model=RepositoryResponse)
def create_repository(
    body: RepositoryCreateRequest,
    request: Request,
    _context: AdminContext = Depends(require_csrf),
    db: Session = Depends(get_db),
):
    project_name = body.project_name.lower()
    from .provider_api import RepositoryUrlMismatch, validate_repository_url
    try:
        validate_repository_url(body.provider.value, body.repository_url, body.owner, body.name)
    except RepositoryUrlMismatch as mismatch:
        raise _api_error(422, mismatch.code, {
            "REPOSITORY_PROVIDER_HOST_MISMATCH": "The provider does not match the repository URL host",
            "REPOSITORY_URL_MISMATCH": "Owner and name must match the repository URL path",
        }[mismatch.code]) from None
    from .repository_runtime import name_releasing
    if name_releasing(db, project_name):
        raise _api_error(409, "REPOSITORY_NAME_RELEASING", "A deleted repository with this project name is still being released")
    repository = Repository(
        project_name=project_name,
        display_name=body.display_name,
        provider=body.provider.value,
        repository_url=body.repository_url,
        owner=body.owner,
        name=body.name,
        target_branch=body.target_branch,
        enabled=body.enabled,
        automatic_update_enabled=body.automatic_update_enabled,
    )
    db.add(repository)
    try:
        db.flush()
        _audit(db, request, action="repository.create", resource_type="repository", resource_id=repository.id, actor=_context.user)
        db.commit()
    except IntegrityError as exc:
        db.rollback()
        raise _api_error(status.HTTP_409_CONFLICT, "REPOSITORY_ALREADY_EXISTS", "Repository project name already exists") from exc
    db.refresh(repository)
    return _repository_response(repository)


def _find_repository(db: Session, repository_id: str) -> Repository:
    repository = db.scalar(
        select(Repository).where(
            Repository.id == repository_id,
            Repository.deleted_at.is_(None),
        )
    )
    if repository is None:
        raise _api_error(status.HTTP_404_NOT_FOUND, "REPOSITORY_NOT_FOUND", "Repository not found")
    return repository


@router.get("/repositories/{repository_id}", response_model=RepositoryResponse)
def get_repository(
    repository_id: str,
    _context: AdminContext = Depends(require_admin),
    db: Session = Depends(get_db),
):
    return _repository_response(_find_repository(db, repository_id))


@router.patch("/repositories/{repository_id}", response_model=RepositoryResponse)
def update_repository(
    repository_id: str,
    body: RepositoryPatchRequest,
    request: Request,
    _context: AdminContext = Depends(require_csrf),
    db: Session = Depends(get_db),
):
    repository = _find_repository(db, repository_id)
    changes = body.model_dump(exclude_unset=True)
    if repository.provider == "github_public" and changes.get("automatic_update_enabled"):
        raise _api_error(422, "PROVIDER_OPERATION_UNSUPPORTED", "GitHub public supports manual sync only")
    for field, value in changes.items():
        if value is None:
            raise _api_error(status.HTTP_422_UNPROCESSABLE_CONTENT, "VALIDATION_ERROR", "Patch values cannot be null")
        setattr(repository, field, value)
    repository.updated_at = utc_now()
    _audit(db, request, action="repository.update", resource_type="repository", resource_id=repository.id, actor=_context.user, details={"fields": sorted(changes)})
    db.commit()
    db.refresh(repository)
    return _repository_response(repository)


@router.delete("/repositories/{repository_id}", status_code=status.HTTP_204_NO_CONTENT)
def delete_repository(
    repository_id: str,
    request: Request,
    _context: AdminContext = Depends(require_csrf),
    db: Session = Depends(get_db),
):
    repository = _find_repository(db, repository_id)
    from .repository_runtime import repository_mode, tombstone_runtime
    if repository_mode():
        try:
            tombstone_runtime(db,repository.id)
        except (OSError,ValueError):
            raise HTTPException(503,detail={"code":"REPOSITORY_ENGINE_UNAVAILABLE","message":"Repository runtime cannot be drained"}) from None
    now = utc_now()
    repository.deleted_at = now
    repository.enabled = False
    repository.automatic_update_enabled = False
    repository.status = "DELETED"
    # its queued and waiting jobs end with the repository, releasing their slots
    from .runtime_decommission import cancel_deleted_repository_jobs
    cancel_deleted_repository_jobs(db, repository.id, now)
    for credential in repository.credentials:
        credential.is_active = False
        credential.rotated_at = now
    # deprovision the repository's memory space in the same transaction
    from .memory_api import delete_repository_space
    removed_memories = delete_repository_space(db, repository.id)
    _audit(db, request, action="repository.delete", resource_type="repository", resource_id=repository.id, actor=_context.user,
           details={"memoriesRemoved": removed_memories})
    db.commit()
    return Response(status_code=status.HTTP_204_NO_CONTENT)


@router.put("/repositories/{repository_id}/credential", response_model=CredentialStatusResponse)
def replace_repository_credential(
    repository_id: str,
    body: CredentialWriteRequest,
    request: Request,
    _context: AdminContext = Depends(require_csrf),
    db: Session = Depends(get_db),
):
    repository = _find_repository(db, repository_id)
    if repository.provider == "github_public":
        raise _api_error(422, "PROVIDER_OPERATION_UNSUPPORTED", "Authentication is not required for GitHub public")
    credential_type = body.credential_type.value
    supported = {
        "gitlab": {"GITLAB_PAT", "GITLAB_PROJECT_ACCESS_TOKEN"},
        "github": {"GITHUB_PAT"},
        "github_enterprise": {"GITHUB_PAT"},
    }
    if credential_type not in supported.get(repository.provider, set()):
        raise _api_error(status.HTTP_422_UNPROCESSABLE_CONTENT, "CREDENTIAL_PROVIDER_MISMATCH", "Credential type does not match repository provider")
    try:
        encryption = CredentialEncryptionService.from_environment()
        verify_or_initialize_key_check(db, encryption, allow_initialize=True)
        encrypted = encryption.encrypt(
            repository.provider,
            credential_type,
            body.secret.get_secret_value(),
        )
    except CredentialConfigurationError as exc:
        raise _api_error(status.HTTP_503_SERVICE_UNAVAILABLE, "CREDENTIAL_KEY_UNAVAILABLE", "Credential encryption is unavailable") from exc

    now = utc_now()
    for previous in repository.credentials:
        if previous.is_active and previous.credential_type == credential_type:
            previous.is_active = False
            previous.rotated_at = now
    credential = ProviderCredential(
        id=encrypted.credential_id,
        repository_id=repository.id,
        provider=repository.provider,
        credential_type=credential_type,
        encrypted_value=encrypted.ciphertext,
        nonce=encrypted.nonce,
        encrypted_dek=encrypted.encrypted_dek,
        dek_nonce=encrypted.dek_nonce,
        key_version=encrypted.key_version,
        masked_value=encrypted.masked_value,
        is_active=True,
    )
    db.add(credential)
    _audit(db, request, action="credential.replace", resource_type="repository", resource_id=repository.id, actor=_context.user, details={"credential_type": credential_type, "key_version": encrypted.key_version})
    db.commit()
    return CredentialStatusResponse(
        credential_configured=True,
        credential_type=credential_type,
        masked_value=encrypted.masked_value,
        last_updated_at=now.isoformat(),
    )
