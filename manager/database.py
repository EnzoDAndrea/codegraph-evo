# Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
from __future__ import annotations

import os
from functools import lru_cache
from collections.abc import Generator

from fastapi import HTTPException, status
from sqlalchemy import create_engine
from sqlalchemy.engine import Engine
from sqlalchemy.orm import Session, sessionmaker


@lru_cache(maxsize=4)
def get_engine(database_url: str) -> Engine:
    kwargs = {"pool_pre_ping": True}
    if database_url.startswith("sqlite"):
        kwargs["connect_args"] = {"check_same_thread": False}
    return create_engine(database_url, **kwargs)


def get_db() -> Generator[Session, None, None]:
    database_url = os.getenv("DATABASE_URL", "")
    if not database_url:
        raise HTTPException(
            status_code=status.HTTP_503_SERVICE_UNAVAILABLE,
            detail="Database is not configured",
        )
    factory = sessionmaker(bind=get_engine(database_url), expire_on_commit=False)
    with factory() as session:
        yield session