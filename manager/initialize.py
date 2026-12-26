# Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
from __future__ import annotations

import logging
import os
import stat
from pathlib import Path

from sqlalchemy.orm import Session

from .operations import configure_logging, event, retention_days, dedupe_days
from .credential_key_check import verify_or_initialize_key_check
from .credentials import CredentialConfigurationError, CredentialEncryptionService
from .database import get_engine


logger = logging.getLogger("codegraph.initialize")


def initialize_workspace_lock(root: Path) -> None:
    root.mkdir(parents=True, exist_ok=True)
    descriptor = os.open(root / ".publish.lock", os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW, 0o600)
    try:
        if not stat.S_ISREG(os.fstat(descriptor).st_mode):
            raise ValueError("INDEX_LOCK_UNAVAILABLE")
    finally:
        os.close(descriptor)


def initialize_telemetry_directory(root: Path) -> None:
    root.mkdir(mode=0o700, parents=True, exist_ok=True)
    descriptor = os.open(root, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        os.fchmod(descriptor, 0o700)
    finally:
        os.close(descriptor)


def main() -> None:
    retention_days()
    dedupe_days()
    if os.getenv("CODEGRAPH_TELEMETRY_INIT_DIR"):
        initialize_telemetry_directory(Path(os.environ["CODEGRAPH_TELEMETRY_INIT_DIR"]))
    try:
        initialize_workspace_lock(Path(os.getenv("PROJECTS_ROOT", "/projects")))
    except (OSError, ValueError):
        logger.error("INDEX_LOCK_UNAVAILABLE")
        raise SystemExit(1) from None
    database_url = os.getenv("DATABASE_URL", "")
    if not database_url:
        logger.error("Manager initialization deferred: database configuration unavailable")
        return
    try:
        encryption = CredentialEncryptionService.from_environment()
        with Session(get_engine(database_url)) as session:
            from .repository_runtime import preflight_runtime_mode
            preflight_runtime_mode(session)
            session.commit()
            verify_or_initialize_key_check(session, encryption, allow_initialize=True)
    except CredentialConfigurationError:
        logger.error("Credential key verification failed; readiness and credential operations remain disabled")
    except Exception:
        logger.error("Manager key verifier initialization failed; readiness remains disabled")


if __name__ == "__main__":
    configure_logging('initialize')
    main()
