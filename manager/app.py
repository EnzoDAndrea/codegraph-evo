# Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
from contextlib import asynccontextmanager
import threading
import asyncio
import hashlib
import os
import re
import shutil
import stat
import tarfile
import tempfile
import time
import uuid
import zipfile

from pathlib import Path
from datetime import timedelta

from fastapi import (
    Depends,
    FastAPI,
    File,
    Header,
    HTTPException,
    UploadFile,
    status,
)
from fastapi.exceptions import RequestValidationError
from fastapi.responses import JSONResponse
from starlette.exceptions import HTTPException as StarletteHTTPException
from starlette.requests import Request

from .operations import retention_days, dedupe_days, event, registry, trusted_peer, configure_logging, positive, start_exporter
from .admin_api import router as admin_router
from .webhook_api import router as webhook_router
from .webhook_receiver import router as webhook_receiver_router
from .ui_api import router as ui_router
from .index_api import router as index_router
from .memory_api import router as memory_router
from .credential_key_check import verify_or_initialize_key_check
from .credentials import CredentialConfigurationError, CredentialEncryptionService
from .database import get_db, get_engine
from .models import AdminUser, Base, Repository, UpdateJob, new_id, utc_now
from .runtime_limits import UPLOAD_DEFAULT_MAX_EXTRACTED_SIZE_MB, UPLOAD_DEFAULT_MAX_SIZE_MB, UPLOAD_MAX_EXTRACTED_FILES
from sqlalchemy import inspect, select
from sqlalchemy.exc import IntegrityError, SQLAlchemyError
from sqlalchemy.orm import Session


PROJECTS_ROOT = Path(
    os.getenv("PROJECTS_ROOT", "/projects")
).resolve()

SIGNAL_DIR = Path(
    os.getenv("SIGNAL_DIR", "/signals")
).resolve()

MANAGER_API_KEY = os.getenv(
    "MANAGER_API_KEY",
    "",
)

MAX_UPLOAD_SIZE = int(
    os.getenv("MAX_UPLOAD_SIZE_MB", str(UPLOAD_DEFAULT_MAX_SIZE_MB))
) * 1024 * 1024

MAX_EXTRACTED_SIZE = int(
    os.getenv("MAX_EXTRACTED_SIZE_MB", str(UPLOAD_DEFAULT_MAX_EXTRACTED_SIZE_MB))
) * 1024 * 1024
MAX_EXTRACTED_FILES = UPLOAD_MAX_EXTRACTED_FILES
PUBLISH_MANIFEST_NAME = ".codegraph-publish.json"
UPLOAD_STAGING_ERROR = "Upload staging is unavailable"
ARCHIVE_LINK_ERROR = "Archive links are not allowed"
ARCHIVE_ENTRY_ERROR = "Archive contains unsupported entries"
ARCHIVE_FILE_COUNT_ERROR = "Archive contains too many files"
ARCHIVE_SIZE_ERROR = "Extracted archive is too large"


PROJECT_ID_RE = re.compile(
    r"^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$"
)


@asynccontextmanager
async def lifespan(_app):
    from .index_observations import ObservationCollector, RepositoryObservationCollector, ObservationConfig
    from .repository_runtime import repository_mode
    observation_config = ObservationConfig.environment()
    retention_days()
    dedupe_days()
    positive('MAINTENANCE_INTERVAL_SECONDS', 3600)
    from .admin_api import session_lifetime
    session_lifetime()  # invalid session lifetime stops the start
    trusted_peer('127.0.0.1')
    stop = threading.Event()
    if os.getenv("DATABASE_URL"):
        from .repository_runtime import preflight_runtime_mode
        from sqlalchemy.orm import Session
        with Session(get_engine(os.environ["DATABASE_URL"])) as runtime_db:
            preflight_runtime_mode(runtime_db)
            runtime_db.commit()
    server = None
    thread = None
    observation_thread = None
    if os.getenv("DATABASE_URL") and os.getenv("CODEGRAPH_TELEMETRY_DIR"):
        collector_class = RepositoryObservationCollector if repository_mode() else ObservationCollector
        collector = collector_class(get_engine(os.environ["DATABASE_URL"]),
                                         Path(os.environ["CODEGRAPH_TELEMETRY_DIR"]), observation_config)
        _app.state.index_observation_collector = collector
        observation_thread = threading.Thread(target=collector.run, args=(stop,), daemon=True,
                                              name="index-observation-collector")
        observation_thread.start()
    if os.getenv('OPERATIONS_ENABLED', 'false').lower() == 'true':
        from .maintenance import run_scheduler
        configure_logging('api')
        engine = get_engine(os.environ['DATABASE_URL'])
        server = start_exporter(engine, PROJECTS_ROOT, SIGNAL_DIR, 'api')
        thread = threading.Thread(target=run_scheduler, args=(engine, stop), daemon=True)
        thread.start()
    try:
        yield
    finally:
        stop.set()
        if observation_thread:
            observation_thread.join(timeout=5)
        _app.state.index_observation_collector = None
        if thread:
            thread.join(timeout=5)
        if server:
            server.shutdown()
            server.server_close()


app = FastAPI(
    lifespan=lifespan,
    title="CodeGraph Project Manager",
    version="0.1.0",
)
app.include_router(admin_router)
app.include_router(webhook_router)
app.include_router(webhook_receiver_router)
app.include_router(ui_router)
app.include_router(index_router)
app.include_router(memory_router)


@app.middleware("http")
async def correlation_middleware(request: Request, call_next):
    supplied = request.headers.get("X-Correlation-ID", "")
    correlation_id = supplied if trusted_peer(request.client.host if request.client else "") and re.fullmatch(r"[A-Za-z0-9._-]{1,128}", supplied) else uuid.uuid4().hex
    request.state.correlation_id = correlation_id
    started = time.monotonic()
    try:
        response = await call_next(request)
    except Exception:
        event('request_failed', correlation_id=correlation_id, error_code='INTERNAL_ERROR')
        response = JSONResponse(status_code=500, content={'code': 'INTERNAL_ERROR', 'message': 'Request failed',
                               'correlationId': correlation_id, 'details': {}})
    route = getattr(request.scope.get('route'), 'path', 'unmatched')
    duration = time.monotonic() - started
    event('http_request_completed', correlation_id=correlation_id, route=route,
          status=response.status_code, duration_ms=round(duration * 1000, 3))
    if route.startswith('/webhooks/'):
        provider = request.path_params.get('provider', 'unknown')
        if '/github/' in route:
            provider = 'github'
        elif '/gitlab/' in route:
            provider = 'gitlab'
        registry.inc('webhook_received_total', provider=provider)
        if response.status_code == 401:
            registry.inc('webhook_invalid_total', provider=provider)
        registry.observe('webhook_request_duration_seconds', duration, provider=provider,
                         outcome='success' if response.status_code == 202 else 'failure')
    response.headers["X-Correlation-ID"] = correlation_id
    return response


def _valid_job_uuid(value):
    try:
        return str(uuid.UUID(value)) == value
    except (ValueError, TypeError, AttributeError):
        return False


@app.exception_handler(StarletteHTTPException)
async def http_error_handler(request: Request, exc: HTTPException):
    detail = exc.detail if isinstance(exc.detail, dict) else {}
    code = detail.get("code") or {
        400: "INVALID_REQUEST",
        401: "UNAUTHENTICATED",
        403: "FORBIDDEN",
        404: "RESOURCE_NOT_FOUND",
        409: "RESOURCE_CONFLICT",
        405: "METHOD_NOT_ALLOWED",
        413: "REQUEST_TOO_LARGE",
        422: "VALIDATION_ERROR",
        429: "RATE_LIMITED",
        503: "SERVICE_UNAVAILABLE",
    }.get(exc.status_code, "INTERNAL_ERROR")
    message = detail.get("message") or (exc.detail if isinstance(exc.detail, str) else "Request failed")
    return JSONResponse(
        status_code=exc.status_code,
        content={
            "code": code,
            "message": message,
            "correlationId": getattr(request.state, "correlation_id", uuid.uuid4().hex),
            "details": {"activeJobId": detail.get("activeJobId")}
                if code == "INDEX_BUSY" and (detail.get("activeJobId") is None
                    or isinstance(detail.get("activeJobId"), str) and _valid_job_uuid(detail["activeJobId"])) else {},
        },
        headers=exc.headers,
    )


@app.exception_handler(RequestValidationError)
async def request_validation_error_handler(request: Request, _exc: RequestValidationError):
    return JSONResponse(
        status_code=status.HTTP_422_UNPROCESSABLE_CONTENT,
        content={
            "code": "VALIDATION_ERROR",
            "message": "Request validation failed",
            "correlationId": getattr(request.state, "correlation_id", uuid.uuid4().hex),
            "details": {},
        },
    )


PROJECTS_ROOT.mkdir(
    parents=True,
    exist_ok=True,
)

SIGNAL_DIR.mkdir(
    parents=True,
    exist_ok=True,
)


def check_auth(x_api_key: str | None):
    if not MANAGER_API_KEY:
        raise HTTPException(
            status_code=500,
            detail="MANAGER_API_KEY is not configured",
        )

    if x_api_key != MANAGER_API_KEY:
        raise HTTPException(
            status_code=status.HTTP_401_UNAUTHORIZED,
            detail="Invalid API key",
        )


def validate_project_id(project_id: str):
    if not PROJECT_ID_RE.fullmatch(project_id):
        raise HTTPException(
            status_code=400,
            detail=(
                "Invalid project id. "
                "Allowed: letters, numbers, '.', '_', '-'"
            ),
        )


def project_path(project_id: str) -> Path:
    validate_project_id(project_id)

    result = (
        PROJECTS_ROOT / project_id
    ).resolve()

    if PROJECTS_ROOT not in result.parents:
        raise HTTPException(
            status_code=400,
            detail="Invalid project path",
        )

    return result


def signal_reindex():
    signal = SIGNAL_DIR / "reindex"
    generation = uuid.uuid4().hex
    temporary = SIGNAL_DIR / (".reindex-" + generation + ".tmp")

    try:
        temporary.write_text(
            generation,
            encoding="utf-8",
        )
        for attempt in range(10):
            try:
                temporary.replace(signal)
                break
            except PermissionError:
                if attempt == 9:
                    raise
                time.sleep(0.01)
    finally:
        temporary.unlink(missing_ok=True)


def safe_destination(
    root: Path,
    relative_name: str,
) -> Path:

    destination = (
        root / relative_name
    ).resolve()

    if destination != root and root not in destination.parents:
        raise HTTPException(
            status_code=400,
            detail="Archive contains unsafe paths",
        )

    return destination


def _validate_tar_members(members: list[tarfile.TarInfo], destination: Path) -> None:
    total_size = 0
    file_count = 0
    for member in members:
        if member.issym() or member.islnk():
            raise HTTPException(status_code=400, detail=ARCHIVE_LINK_ERROR)
        if not member.isfile() and not member.isdir():
            raise HTTPException(status_code=400, detail=ARCHIVE_ENTRY_ERROR)
        safe_destination(destination, member.name)
        if member.isfile():
            file_count += 1
            total_size += member.size
            if file_count > MAX_EXTRACTED_FILES:
                raise HTTPException(status_code=413, detail=ARCHIVE_FILE_COUNT_ERROR)
            if total_size > MAX_EXTRACTED_SIZE:
                raise HTTPException(status_code=413, detail=ARCHIVE_SIZE_ERROR)


def _extract_tar_member(tf: tarfile.TarFile, member: tarfile.TarInfo, destination: Path) -> None:
    target = safe_destination(destination, member.name)
    if member.isdir():
        target.mkdir(parents=True, exist_ok=True)
        return
    source = tf.extractfile(member)
    if source is None:
        return
    target.parent.mkdir(parents=True, exist_ok=True)
    with source, target.open("wb") as output:
        shutil.copyfileobj(source, output)


def extract_tar(archive: Path, destination: Path) -> None:
    with tarfile.open(archive, mode="r:*") as tf:
        members = tf.getmembers()
        _validate_tar_members(members, destination)
        for member in members:
            _extract_tar_member(tf, member, destination)


def _validate_zip_members(infos: list[zipfile.ZipInfo], destination: Path) -> None:
    total_size = 0
    file_count = 0
    for info in infos:
        safe_destination(destination, info.filename)
        mode = (info.external_attr >> 16) & 0o170000
        if mode == 0o120000:
            raise HTTPException(status_code=400, detail=ARCHIVE_LINK_ERROR)
        if mode not in (0, 0o100000, 0o040000):
            raise HTTPException(status_code=400, detail=ARCHIVE_ENTRY_ERROR)
        if not info.is_dir():
            file_count += 1
            total_size += info.file_size
            if file_count > MAX_EXTRACTED_FILES:
                raise HTTPException(status_code=413, detail=ARCHIVE_FILE_COUNT_ERROR)
            if total_size > MAX_EXTRACTED_SIZE:
                raise HTTPException(status_code=413, detail=ARCHIVE_SIZE_ERROR)


def _extract_zip_member(zf: zipfile.ZipFile, info: zipfile.ZipInfo, destination: Path) -> None:
    target = safe_destination(destination, info.filename)
    if info.is_dir():
        target.mkdir(parents=True, exist_ok=True)
        return
    target.parent.mkdir(parents=True, exist_ok=True)
    with zf.open(info) as source, target.open("wb") as output:
        shutil.copyfileobj(source, output)


def extract_zip(archive: Path, destination: Path) -> None:
    with zipfile.ZipFile(archive) as zf:
        infos = zf.infolist()
        _validate_zip_members(infos, destination)
        for info in infos:
            _extract_zip_member(zf, info, destination)


def extract_archive(
    archive: Path,
    filename: str,
    destination: Path,
):

    lower = filename.lower()

    if lower.endswith(
        (".tar.gz", ".tgz", ".tar")
    ):
        extract_tar(
            archive,
            destination,
        )

        return

    if lower.endswith(".zip"):
        extract_zip(
            archive,
            destination,
        )

        return

    raise HTTPException(
        status_code=400,
        detail=(
            "Unsupported archive. "
            "Use .tar.gz, .tgz, .tar or .zip"
        ),
    )


def validate_extracted_archive(destination: Path) -> None:
    file_count = 0
    total_size = 0
    for entry in destination.rglob("*"):
        relative = entry.relative_to(destination)
        metadata = entry.lstat()
        if (
            ".git" in relative.parts
            or entry.name == PUBLISH_MANIFEST_NAME
            or stat.S_ISLNK(metadata.st_mode)
            or (not stat.S_ISDIR(metadata.st_mode) and not stat.S_ISREG(metadata.st_mode))
            or (stat.S_ISREG(metadata.st_mode) and metadata.st_nlink != 1)
        ):
            raise HTTPException(status_code=400, detail="Archive contains unsupported workspace content")
        if stat.S_ISREG(metadata.st_mode):
            file_count += 1
            total_size += metadata.st_size
            if file_count > MAX_EXTRACTED_FILES:
                raise HTTPException(status_code=413, detail="Archive contains too many files")
            if total_size > MAX_EXTRACTED_SIZE:
                raise HTTPException(status_code=413, detail="Extracted archive is too large")


async def save_uploaded_archive(archive: UploadFile, archive_path: Path) -> tuple[int, str]:
    size = 0
    digest = hashlib.sha256()
    output = await asyncio.to_thread(archive_path.open, "wb")
    try:
        while True:
            chunk = await archive.read(1024 * 1024)
            if not chunk:
                break
            size += len(chunk)
            if size > MAX_UPLOAD_SIZE:
                raise HTTPException(status_code=413, detail="Upload is too large")
            await asyncio.to_thread(output.write, chunk)
            digest.update(chunk)
    finally:
        await asyncio.to_thread(output.close)
    return size, digest.hexdigest()


def get_or_create_manual_repository(db: Session, project_name: str) -> Repository:
    repository = db.scalar(
        select(Repository).where(Repository.project_name == project_name,
                                 Repository.deleted_at.is_(None)).with_for_update()
    )
    if repository is not None:
        if repository.deleted_at is not None or not repository.enabled:
            raise HTTPException(status_code=409, detail="Project is unavailable for upload")
        return repository
    from .repository_runtime import name_releasing
    if name_releasing(db, project_name):
        raise HTTPException(status_code=409, detail="Project is unavailable for upload")
    repository = Repository(
        id=new_id(), project_name=project_name, display_name=project_name,
        provider="manual", repository_url=None, owner=None, name=None, target_branch=None,
        enabled=True, automatic_update_enabled=False, status="NOT_SYNCED",
    )
    db.add(repository)
    db.flush()
    return repository


def queue_manual_upload(
    db: Session, request: Request, project_name: str, extract_dir: Path, upload_digest: str,
) -> tuple[str, Path]:
    try:
        repository = get_or_create_manual_repository(db, project_name)
    except IntegrityError as exc:
        db.rollback()
        raise HTTPException(
            status_code=409,
            detail="Project upload conflicts with an existing project",
        ) from exc
    job_id = new_id()
    now = utc_now()
    db.add(UpdateJob(
        id=job_id, repository_id=repository.id, source="MANUAL_UPLOAD", branch=None,
        requested_commit_sha=None, upload_digest=upload_digest, status="QUEUED",
        attempt=0, max_attempts=4, available_at=now, correlation_id=request.state.correlation_id,
        queued_at=now, created_at=now, updated_at=now, expires_at=now + timedelta(days=retention_days()),
    ))

    uploads_root = PROJECTS_ROOT / ".uploads"
    upload_parent = uploads_root / repository.id
    if uploads_root.is_symlink() or upload_parent.is_symlink():
        raise HTTPException(status_code=500, detail=UPLOAD_STAGING_ERROR)
    uploads_root.mkdir(mode=0o700, exist_ok=True)
    os.chmod(uploads_root, 0o700)
    upload_parent.mkdir(mode=0o700, exist_ok=True)
    os.chmod(upload_parent, 0o700)
    if upload_parent.is_symlink():
        raise HTTPException(status_code=500, detail=UPLOAD_STAGING_ERROR)
    payload_path = upload_parent / job_id
    if payload_path.exists() or payload_path.is_symlink():
        raise HTTPException(status_code=500, detail=UPLOAD_STAGING_ERROR)
    extract_dir.rename(payload_path)

    try:
        db.commit()
        registry.inc('update_jobs_total', provider='manual', source='MANUAL_UPLOAD')
        event('upload_job_created', correlation_id=request.state.correlation_id, job_id=job_id, repository_id=repository.id)
    except IntegrityError as exc:
        db.rollback()
        shutil.rmtree(payload_path, ignore_errors=True)
        raise HTTPException(
            status_code=409,
            detail="Project upload conflicts with an existing project",
        ) from exc
    except SQLAlchemyError:
        db.rollback()
        shutil.rmtree(payload_path, ignore_errors=True)
        raise HTTPException(status_code=503, detail="Upload job could not be persisted") from None
    return job_id, payload_path


async def wait_for_upload_job(engine, job_id: str) -> str:
    while True:
        with Session(engine) as db:
            job_status = db.scalar(select(UpdateJob.status).where(UpdateJob.id == job_id))
        if job_status in {"SUCCESS", "FAILED"}:
            return job_status
        if job_status is None:
            return "FAILED"
        await asyncio.sleep(0.2)


@app.get("/health")
def health():
    return {
        "status": "ok",
    }


@app.get("/api/v1/health")
def api_health():
    return {"status": "alive"}


@app.get("/api/v1/ready")
def api_ready():
    checks = {"database": "not_ready", "credentialKey": "not_ready"}
    database_url = os.getenv("DATABASE_URL", "")
    try:
        if not database_url:
            raise RuntimeError("database is not configured")
        engine = get_engine(database_url)
        with engine.connect() as connection:
            inspector = inspect(connection)
            available_tables = set(inspector.get_table_names())
            if not set(Base.metadata.tables).issubset(available_tables):
                raise RuntimeError("Database schema is incomplete")
            for table_name, table in Base.metadata.tables.items():
                available_columns = {column["name"] for column in inspector.get_columns(table_name)}
                if not set(table.columns.keys()).issubset(available_columns):
                    raise RuntimeError("Database schema is incomplete")
            connection.execute(select(AdminUser.id).limit(1))
        checks["database"] = "ready"
    except (SQLAlchemyError, RuntimeError):
        checks["database"] = "not_ready"

    if checks["database"] == "ready":
        try:
            encryption = CredentialEncryptionService.from_environment()
            with Session(engine) as session:
                verify_or_initialize_key_check(session, encryption, allow_initialize=False)
            checks["credentialKey"] = "ready"
        except (CredentialConfigurationError, SQLAlchemyError):
            checks["credentialKey"] = "not_ready"

    ready = all(value == "ready" for value in checks.values())
    return JSONResponse(
        status_code=200 if ready else status.HTTP_503_SERVICE_UNAVAILABLE,
        content={"status": "ready" if ready else "not_ready", "checks": checks},
    )


@app.get("/api/v1/version")
def api_version():
    return {"version": app.version, "apiVersion": "v1"}


@app.get("/api/v1/projects")
def list_projects(
    x_api_key: str | None = Header(
        default=None,
        alias="X-API-Key",
    ),
):

    check_auth(x_api_key)

    projects = []

    for path in sorted(
        PROJECTS_ROOT.iterdir()
    ):

        if not path.is_dir():
            continue

        if path.name.startswith("."):
            continue

        projects.append(
            {
                "id": path.name,
                "path": str(path),
            }
        )

    return {
        "projects": projects,
        "count": len(projects),
    }


@app.get("/api/v1/projects/{project_id}")
def get_project(
    project_id: str,
    x_api_key: str | None = Header(
        default=None,
        alias="X-API-Key",
    ),
):

    check_auth(x_api_key)
    path = project_path(project_id)
    if not path.is_dir():
        raise HTTPException(status_code=404, detail="Project not found")

    file_count = sum(
        1
        for p in path.rglob("*")
        if p.is_file()
    )

    return {
        "id": project_id,
        "path": str(path),
        "files": file_count,
    }


@app.put("/api/v1/projects/{project_id}")
async def upload_project(
    project_id: str,
    request: Request,
    archive: UploadFile = File(...),
    x_api_key: str | None = Header(default=None, alias="X-API-Key"),
    db: Session = Depends(get_db),
):
    check_auth(x_api_key)
    validate_project_id(project_id)

    incoming_root = PROJECTS_ROOT / ".incoming"
    if incoming_root.is_symlink():
        raise HTTPException(status_code=500, detail=UPLOAD_STAGING_ERROR)
    incoming_root.mkdir(parents=True, exist_ok=True)
    workdir = incoming_root / f"{project_id}-{uuid.uuid4().hex}"
    extract_dir = workdir / "content"
    extract_dir.mkdir(parents=True, exist_ok=False)
    archive_path = workdir / "upload.bin"
    payload_path: Path | None = None

    try:
        size, archive_digest = await save_uploaded_archive(archive, archive_path)
        extract_archive(archive_path, archive.filename or "", extract_dir)
        validate_extracted_archive(extract_dir)
        project_name = project_id.lower()
        job_id, payload_path = queue_manual_upload(
            db, request, project_name, extract_dir, archive_digest,
        )
        engine = db.get_bind()
        db.close()
        job_status = await wait_for_upload_job(engine, job_id)
        if job_status == "FAILED":
            shutil.rmtree(payload_path, ignore_errors=True)
            raise HTTPException(
                status_code=502,
                detail={"code": "UPLOAD_JOB_FAILED", "message": "Workspace update failed"},
            )

        return {
            "status": "uploaded", "project": project_name, "bytes": size,
            "path": str(project_path(project_name)), "reindexRequested": True,
        }
    finally:
        shutil.rmtree(workdir, ignore_errors=True)


@app.delete("/api/v1/projects/{project_id}")
def delete_project(
    project_id: str,
    x_api_key: str | None = Header(default=None, alias="X-API-Key"),
):
    check_auth(x_api_key)
    path = project_path(project_id)
    if not path.exists():
        raise HTTPException(status_code=404, detail="Project not found")
    shutil.rmtree(path)
    signal_reindex()
    return {"status": "deleted", "project": project_id, "reindexRequested": True}
