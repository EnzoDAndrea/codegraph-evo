# Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
from __future__ import annotations

from sqlalchemy import func, select
from sqlalchemy.exc import IntegrityError
from sqlalchemy.orm import Session

from .credentials import CredentialConfigurationError, CredentialEncryptionService
from .models import EncryptionKeyCheck, ProviderCredential, Webhook


def verify_or_initialize_key_check(
    session: Session,
    encryption: CredentialEncryptionService,
    *,
    allow_initialize: bool,
) -> None:
    version = encryption.key_version
    existing = session.get(EncryptionKeyCheck, version)
    if existing is not None:
        encryption.verify_key_check(existing.nonce, existing.ciphertext, existing.key_version)
        return

    credential_count = session.scalar(select(func.count()).select_from(ProviderCredential)) or 0
    webhook_count = session.scalar(select(func.count()).select_from(Webhook)) or 0
    if credential_count or webhook_count:
        raise CredentialConfigurationError("Active credential key verifier is missing")
    if not allow_initialize:
        return

    nonce, ciphertext = encryption.create_key_check()
    session.add(EncryptionKeyCheck(key_version=version, nonce=nonce, ciphertext=ciphertext))
    try:
        session.commit()
    except IntegrityError:
        session.rollback()
        existing = session.get(EncryptionKeyCheck, version)
        if existing is None:
            raise
        encryption.verify_key_check(existing.nonce, existing.ciphertext, existing.key_version)