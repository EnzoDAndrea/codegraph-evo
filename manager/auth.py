# Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
from __future__ import annotations

import hashlib
import hmac
import secrets
from datetime import datetime, timezone

from argon2 import PasswordHasher
from argon2.exceptions import InvalidHashError, VerificationError, VerifyMismatchError


_password_hasher = PasswordHasher()


def normalize_username(username: str) -> str:
    return username.strip().casefold()


def hash_password(password: str) -> str:
    return _password_hasher.hash(password)


def verify_password(password_hash: str, password: str) -> bool:
    try:
        return _password_hasher.verify(password_hash, password)
    except (InvalidHashError, VerificationError, VerifyMismatchError):
        return False


def create_session_token() -> str:
    return secrets.token_urlsafe(32)


def create_csrf_token(session_token: str) -> str:
    return hmac.new(
        session_token.encode("utf-8"),
        b"codegraph-manager-csrf-v1",
        hashlib.sha256,
    ).hexdigest()


def digest_token(token: str) -> str:
    return hashlib.sha256(token.encode("utf-8")).hexdigest()


def constant_time_token_match(expected: str, supplied: str) -> bool:
    return secrets.compare_digest(expected.encode("utf-8"), supplied.encode("utf-8"))


def utc_now() -> datetime:
    return datetime.now(timezone.utc)