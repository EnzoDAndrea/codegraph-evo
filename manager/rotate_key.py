# Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
"""Offline transactional KEK rotation. Writers must be stopped by the operator."""
import argparse
import os
from sqlalchemy import delete, select, text
from sqlalchemy.orm import Session
from .credentials import CredentialEncryptionService, load_master_key
from .credential_key_check import verify_or_initialize_key_check
from .database import get_engine
from .models import AuditEvent, EncryptionKeyCheck, ProviderCredential, Webhook, new_id, utc_now
from .operations import configure_logging, event, retention_days
from datetime import timedelta


def rotate(engine, old, new):
    if old.key_version == new.key_version:
        raise ValueError('New key version must differ')
    with Session(engine) as db:
        if engine.dialect.name != 'postgresql':
            raise ValueError('Rotation requires PostgreSQL')
        # Reject any concurrent use of these tables; operator has stopped all writers.
        db.execute(text('LOCK TABLE provider_credentials, webhooks, encryption_key_checks IN ACCESS EXCLUSIVE MODE NOWAIT'))
        verifier = db.get(EncryptionKeyCheck, old.key_version)
        if verifier is None:
            raise ValueError('Old verifier required')
        old.verify_key_check(verifier.nonce, verifier.ciphertext, verifier.key_version)
        if db.get(EncryptionKeyCheck, new.key_version):
            raise ValueError('New version already exists')
        count = 0
        for model in (ProviderCredential, Webhook):
            for row in db.scalars(select(model).with_for_update()):
                if row.key_version != old.key_version:
                    raise ValueError('Mixed key versions require an explicit keyring migration')
                credential_id = row.id if model is ProviderCredential else row.secret_credential_id
                credential_type = row.credential_type if model is ProviderCredential else 'WEBHOOK_SECRET'
                ciphertext = row.encrypted_value if model is ProviderCredential else row.encrypted_secret
                # Authenticate the complete ciphertext before changing anything.
                old.decrypt(credential_id=credential_id, provider=row.provider, credential_type=credential_type,
                            ciphertext=ciphertext, nonce=row.nonce, encrypted_dek=row.encrypted_dek, dek_nonce=row.dek_nonce)
                row.encrypted_dek, row.dek_nonce, row.key_version = new.rewrap_data_key(
                    old_master_key=old._master_key, credential_id=credential_id, provider=row.provider,
                    credential_type=credential_type, encrypted_dek=row.encrypted_dek, dek_nonce=row.dek_nonce)
                count += 1
        nonce, ciphertext = new.create_key_check()
        db.execute(delete(EncryptionKeyCheck))
        db.add(EncryptionKeyCheck(key_version=new.key_version, nonce=nonce, ciphertext=ciphertext))
        db.add(AuditEvent(action='credential.kek.rotate', resource_type='installation', outcome='SUCCESS',
                          correlation_id=new_id(), details={'count': count, 'key_version': new.key_version},
                          expires_at=utc_now()+timedelta(days=retention_days())))
        db.commit()
    event('credential_key_rotated', state='SUCCESS')
    return count


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--writers-stopped', action='store_true', required=True)
    args = parser.parse_args()
    configure_logging('key_rotation')
    try:
        old = CredentialEncryptionService.from_environment()
        new = CredentialEncryptionService(load_master_key(os.environ['NEW_CREDENTIALS_MASTER_KEY_FILE']),
                                          os.environ['NEW_CREDENTIALS_MASTER_KEY_VERSION'])
        rotate(get_engine(os.environ['DATABASE_URL']), old, new)
    except Exception:
        event('credential_key_rotation_failed', error_code='ROTATION_ABORTED')
        raise SystemExit(1) from None


if __name__ == '__main__':
    main()
