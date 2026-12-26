# Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
from __future__ import annotations

import base64
import os
import secrets
import uuid
from dataclasses import dataclass
from pathlib import Path

from cryptography.exceptions import InvalidTag
from cryptography.hazmat.primitives.ciphers.aead import AESGCM


class CredentialConfigurationError(RuntimeError):
    pass


class CredentialIntegrityError(RuntimeError):
    pass


class CredentialKeyMismatch(CredentialConfigurationError):
    pass


@dataclass(frozen=True)
class EncryptedCredential:
    credential_id: str
    ciphertext: bytes
    nonce: bytes
    encrypted_dek: bytes
    dek_nonce: bytes
    key_version: str
    masked_value: str


def _associated_data(credential_id: str, provider: str, credential_type: str) -> bytes:
    return b"\0".join((
        credential_id.encode("utf-8"),
        provider.encode("utf-8"),
        credential_type.encode("utf-8"),
        b"schema-v1",
    ))


def _mask(secret: str) -> str:
    if len(secret) < 8:
        return "********"
    return secret[:3] + "*" * min(16, len(secret) - 6) + secret[-3:]


def load_master_key(path: str | None = None) -> bytes:
    key_file = path or os.getenv("CREDENTIALS_MASTER_KEY_FILE", "")
    if not key_file:
        raise CredentialConfigurationError("Credential key source is not configured")
    try:
        encoded = Path(key_file).read_bytes()
        key = base64.b64decode(b"".join(encoded.split()), validate=True)
    except (OSError, ValueError) as exc:
        raise CredentialConfigurationError("Credential key source is unavailable or invalid") from exc
    if len(key) != 32:
        raise CredentialConfigurationError("Credential key must decode to exactly 32 bytes")
    return key


class CredentialEncryptionService:
    KEY_CHECK_MARKER = b"codegraph-credential-key-check:v1"

    def __init__(self, master_key: bytes, key_version: str = "local-v1") -> None:
        if len(master_key) != 32:
            raise CredentialConfigurationError("Credential key must be 32 bytes")
        self._master_key = master_key
        self._key_version = key_version

    @property
    def key_version(self) -> str:
        return self._key_version

    @classmethod
    def from_environment(cls) -> CredentialEncryptionService:
        return cls(load_master_key(), os.getenv("CREDENTIALS_MASTER_KEY_VERSION", "local-v1"))

    def encrypt(self, provider: str, credential_type: str, secret: str) -> EncryptedCredential:
        credential_id = str(uuid.uuid4())
        dek = secrets.token_bytes(32)
        nonce = secrets.token_bytes(12)
        dek_nonce = secrets.token_bytes(12)
        aad = _associated_data(credential_id, provider, credential_type)
        ciphertext = AESGCM(dek).encrypt(nonce, secret.encode("utf-8"), aad)
        encrypted_dek = AESGCM(self._master_key).encrypt(dek_nonce, dek, aad)
        return EncryptedCredential(
            credential_id=credential_id,
            ciphertext=ciphertext,
            nonce=nonce,
            encrypted_dek=encrypted_dek,
            dek_nonce=dek_nonce,
            key_version=self._key_version,
            masked_value=_mask(secret),
        )

    def decrypt(
        self,
        *,
        credential_id: str,
        provider: str,
        credential_type: str,
        ciphertext: bytes,
        nonce: bytes,
        encrypted_dek: bytes,
        dek_nonce: bytes,
    ) -> str:
        aad = _associated_data(credential_id, provider, credential_type)
        try:
            dek = AESGCM(self._master_key).decrypt(dek_nonce, encrypted_dek, aad)
            plaintext = AESGCM(dek).decrypt(nonce, ciphertext, aad)
            return plaintext.decode("utf-8")
        except (InvalidTag, UnicodeDecodeError, ValueError) as exc:
            from .operations import registry
            registry.inc('credential_decrypt_failures_total')
            raise CredentialIntegrityError("Credential ciphertext authentication failed") from exc

    def rewrap_data_key(
        self,
        *,
        old_master_key: bytes,
        credential_id: str,
        provider: str,
        credential_type: str,
        encrypted_dek: bytes,
        dek_nonce: bytes,
    ) -> tuple[bytes, bytes, str]:
        aad = _associated_data(credential_id, provider, credential_type)
        try:
            dek = AESGCM(old_master_key).decrypt(dek_nonce, encrypted_dek, aad)
        except (InvalidTag, ValueError) as exc:
            raise CredentialIntegrityError("Credential key wrapping authentication failed") from exc
        new_nonce = secrets.token_bytes(12)
        new_wrapped_dek = AESGCM(self._master_key).encrypt(new_nonce, dek, aad)
        return new_wrapped_dek, new_nonce, self._key_version

    def create_key_check(self) -> tuple[bytes, bytes]:
        nonce = secrets.token_bytes(12)
        aad = f"{self._key_version}\0master-key-check\0v1".encode("utf-8")
        ciphertext = AESGCM(self._master_key).encrypt(nonce, self.KEY_CHECK_MARKER, aad)
        return nonce, ciphertext

    def verify_key_check(self, nonce: bytes, ciphertext: bytes, key_version: str) -> None:
        aad = f"{key_version}\0master-key-check\0v1".encode("utf-8")
        try:
            marker = AESGCM(self._master_key).decrypt(nonce, ciphertext, aad)
        except (InvalidTag, ValueError) as exc:
            raise CredentialKeyMismatch("Credential master key does not match the active key version") from exc
        if not secrets.compare_digest(marker, self.KEY_CHECK_MARKER):
            raise CredentialKeyMismatch("Credential master key verifier is invalid")