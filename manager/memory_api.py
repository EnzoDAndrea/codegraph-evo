# Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
"""internal API of the MCP memories, one space per repository.

The engine reaches it from the internal network only. Each request carries ``X-Memory-Token`` =
HMAC-SHA256(memory service key, space): a token is valid for its own space only. The manager is the
single owner of memory writes; vectors live in pgvector (exact cosine search, no ANN index).
"""

from __future__ import annotations

import hashlib
import hmac
import math
import os
import re
from pathlib import Path

from fastapi import APIRouter, Depends, Header, HTTPException
from pydantic import BaseModel, Field
from sqlalchemy import delete, func, select, text, update
from sqlalchemy.orm import Session

from .database import get_db
from .models import MemoryEntry, MemorySpace, MemoryVector, Repository, utc_now

router = APIRouter(prefix="/internal/v1/memory-spaces", tags=["Internal memory"])

SPACE = re.compile(r"global|[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}")
MEMORY_ID = re.compile(r"[A-Za-z0-9._:-]{1,128}")
PROFILE = re.compile(r"[A-Za-z0-9._:/-]{1,128}")
MAX_DIMENSION = 16000


def _error(status_code: int, code: str) -> HTTPException:
    return HTTPException(status_code, detail={"code": code})


def service_key() -> bytes | None:
    path = os.getenv("MEMORY_SERVICE_KEY_FILE")
    if not path:
        return None
    try:
        key = Path(path).read_bytes().strip()
    except OSError:
        return None
    return key or None


def space_token(key: bytes, space: str) -> str:
    """The token of one space; the controller and the Compose reader compute it the same way."""
    return hmac.new(key, space.encode("ascii"), hashlib.sha256).hexdigest()


def authorize(space: str, x_memory_token: str | None = Header(default=None)) -> str:
    if not SPACE.fullmatch(space):
        raise _error(404, "MEMORY_SPACE_NOT_FOUND")
    key = service_key()
    if key is None:
        raise _error(503, "MEMORY_SERVICE_DISABLED")
    if not x_memory_token or not hmac.compare_digest(x_memory_token.encode(), space_token(key, space).encode()):
        raise _error(401, "MEMORY_TOKEN_INVALID")
    return space


def _space(db: Session, space: str, *, create: bool) -> MemorySpace | None:
    record = db.get(MemorySpace, space)
    if space != "global":
        repository = db.get(Repository, space)
        if repository is None or repository.deleted_at is not None:
            raise _error(404, "MEMORY_SPACE_NOT_FOUND")
    if record is None and create:
        record = MemorySpace(space=space, repository_id=None if space == "global" else space, version=0, created_at=utc_now())
        db.add(record)
        db.flush()
    return record


def _bump(db: Session, space: str) -> int:
    db.execute(update(MemorySpace).where(MemorySpace.space == space).values(version=MemorySpace.version + 1))
    return db.scalar(select(MemorySpace.version).where(MemorySpace.space == space))


class VectorIn(BaseModel):
    profile: str
    dimension: int = Field(gt=0, le=MAX_DIMENSION)
    embedding: list[float | None]


class MemoryIn(BaseModel):
    body: dict
    vector: VectorIn | None = None


class SearchIn(BaseModel):
    profile: str
    embedding: list[float]
    limit: int = Field(default=20, ge=1, le=1000)


def _valid_vector(vector: VectorIn) -> bool:
    """pgvector rejects NaN/Inf and cosine is undefined for a zero vector: such a vector is kept out of the
    search (valid=false) and the memory is treated as needing a new embedding, never dropped."""
    values = vector.embedding
    return (len(values) == vector.dimension
            and all(value is not None and math.isfinite(value) for value in values)
            and any(value != 0 for value in values))


@router.get("/{space}/memories")
def list_memories(space: str = Depends(authorize), profile: str | None = None, db: Session = Depends(get_db)):
    record = _space(db, space, create=False)
    memories = db.scalars(select(MemoryEntry).where(MemoryEntry.space == space).order_by(MemoryEntry.memory_id)).all()
    vectors = select(MemoryVector).where(MemoryVector.space == space, MemoryVector.valid.is_(True))
    if profile is not None:
        vectors = vectors.where(MemoryVector.profile == profile)
    return {
        "space": space,
        "version": record.version if record else 0,
        "memories": [{"memoryId": row.memory_id, "body": row.body} for row in memories],
        "vectors": [{"memoryId": row.memory_id, "profile": row.profile, "dimension": row.dimension, "embedding": row.embedding}
                    for row in db.scalars(vectors.order_by(MemoryVector.memory_id, MemoryVector.profile)).all()],
    }


@router.get("/{space}/memories/version")
def memory_version(space: str = Depends(authorize), db: Session = Depends(get_db)):
    record = _space(db, space, create=False)
    return {"space": space, "version": record.version if record else 0}


@router.put("/{space}/memories/{memory_id}")
def put_memory(memory_id: str, body: MemoryIn, space: str = Depends(authorize), db: Session = Depends(get_db)):
    if not MEMORY_ID.fullmatch(memory_id) or (body.vector and not PROFILE.fullmatch(body.vector.profile)):
        raise _error(422, "MEMORY_ARGUMENT_INVALID")
    _space(db, space, create=True)
    entry = db.get(MemoryEntry, (space, memory_id))
    now = utc_now()
    if entry is None:
        db.add(MemoryEntry(space=space, memory_id=memory_id, body=body.body, created_at=now, updated_at=now))
    else:
        entry.body = body.body
        entry.updated_at = now
    db.flush()
    vector_valid = None
    if body.vector is not None:
        vector_valid = _valid_vector(body.vector)
        stored = db.get(MemoryVector, (space, memory_id, body.vector.profile))
        values = dict(dimension=body.vector.dimension, valid=vector_valid,
                      embedding=[float(v) for v in body.vector.embedding] if vector_valid else None)
        if stored is None:
            db.add(MemoryVector(space=space, memory_id=memory_id, profile=body.vector.profile, **values))
        else:
            for key, value in values.items():
                setattr(stored, key, value)
    version = _bump(db, space)
    db.commit()
    return {"space": space, "memoryId": memory_id, "version": version, "vectorValid": vector_valid}


@router.delete("/{space}/memories/{memory_id}")
def delete_memory(memory_id: str, space: str = Depends(authorize), db: Session = Depends(get_db)):
    if not MEMORY_ID.fullmatch(memory_id):
        raise _error(422, "MEMORY_ARGUMENT_INVALID")
    record = _space(db, space, create=False)
    deleted = 0
    if record is not None:
        db.execute(delete(MemoryVector).where(MemoryVector.space == space, MemoryVector.memory_id == memory_id))
        deleted = db.execute(delete(MemoryEntry).where(MemoryEntry.space == space, MemoryEntry.memory_id == memory_id)).rowcount
    version = _bump(db, space) if record is not None else 0
    db.commit()
    return {"space": space, "memoryId": memory_id, "deleted": bool(deleted), "version": version}


def _cosine(a: list[float], b: list[float]) -> float:
    dot = sum(x * y for x, y in zip(a, b))
    norm = math.sqrt(sum(x * x for x in a)) * math.sqrt(sum(y * y for y in b))
    return dot / norm if norm else 0.0


@router.post("/{space}/memories/semantic-search")
def semantic_search(body: SearchIn, space: str = Depends(authorize), db: Session = Depends(get_db)):
    """Exact cosine top-k over the valid vectors of one space and profile; ties by memory id."""
    if not PROFILE.fullmatch(body.profile) or not body.embedding or len(body.embedding) > MAX_DIMENSION \
            or not all(math.isfinite(v) for v in body.embedding) or not any(v != 0 for v in body.embedding):
        raise _error(422, "MEMORY_ARGUMENT_INVALID")
    _space(db, space, create=False)
    if db.get_bind().dialect.name == "postgresql":
        query = "[" + ",".join(repr(float(v)) for v in body.embedding) + "]"
        rows = db.execute(text(
            "SELECT memory_id, 1 - (embedding <=> CAST(:query AS vector)) AS similarity FROM memory_vectors "
            "WHERE space = :space AND profile = :profile AND valid AND dimension = :dimension "
            "ORDER BY embedding <=> CAST(:query AS vector), memory_id LIMIT :limit"),
            dict(query=query, space=space, profile=body.profile, dimension=len(body.embedding), limit=body.limit)).all()
        results = [(row.memory_id, float(row.similarity)) for row in rows]
    else:
        candidates = db.scalars(select(MemoryVector).where(
            MemoryVector.space == space, MemoryVector.profile == body.profile, MemoryVector.valid.is_(True),
            MemoryVector.dimension == len(body.embedding))).all()
        scored = sorted(((row.memory_id, _cosine(body.embedding, row.embedding)) for row in candidates),
                        key=lambda item: (-item[1], item[0]))
        results = scored[:body.limit]
    return {"space": space, "profile": body.profile, "exact": True,
            "results": [{"memoryId": memory_id, "similarity": similarity} for memory_id, similarity in results]}


def delete_repository_space(db: Session, repository_id: str) -> int:
    """Deprovisioning (repositories are soft-deleted): drop the space of the repository and its memories in
    the caller's transaction; returns how many memories were removed."""
    count = db.scalar(select(func.count()).select_from(MemoryEntry).where(MemoryEntry.space == repository_id)) or 0
    db.execute(delete(MemoryVector).where(MemoryVector.space == repository_id))
    db.execute(delete(MemoryEntry).where(MemoryEntry.space == repository_id))
    db.execute(delete(MemorySpace).where(MemorySpace.space == repository_id))
    return count
