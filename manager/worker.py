# Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
from __future__ import annotations

import asyncio
import base64
import logging
import os
import re
import secrets
import shutil
import socket
import subprocess
import threading
import time
from datetime import datetime, timedelta, timezone
from dataclasses import dataclass
from pathlib import Path
from urllib.parse import urlsplit

from sqlalchemy import select, update
from sqlalchemy.orm import Session, selectinload

from .operations import registry, event, configure_logging, start_exporter, retention_days, dedupe_days
from .credentials import CredentialConfigurationError, CredentialEncryptionService, CredentialIntegrityError
from .database import get_engine
from .job_queue import LEASED_JOB_STATES, JobLease, claim_next_job, heartbeat_job
from .models import Repository, UpdateJob, WorkspacePublishIntent, utc_now
from .runtime_limits import workspace_limits
from .provider_api import ProviderNetworkPolicy, ProviderRequestError, validate_public_repository_url
from .source_file_links import remove_internal_directory_links
from .workspace_publisher import WorkspaceLimitExceeded, WorkspacePublisher
from .worker_diagnostics import is_transient, log_worker_error


logger = logging.getLogger("codegraph.worker")
SHA_PATTERN = re.compile(r"(?:[a-fA-F0-9]{40}|[a-fA-F0-9]{64})\Z")
UPLOAD_DIGEST_PATTERN = re.compile(r"[a-f0-9]{64}\Z")
WORKSPACE_ID_PATTERN = re.compile(r"[A-Za-z0-9_-]{1,64}\Z")
RETRY_DELAYS = (30, 120, 600)
LEASE_LOST_MESSAGE = "Worker lease was lost"
ERROR_MESSAGES = {
    "PUBLIC_REPOSITORY_UNAVAILABLE": "Repository is not publicly accessible",
    "PROVIDER_RATE_LIMITED": "GitHub rate limit reached; retry is delayed",
    "PROVIDER_PERMISSION_DENIED": "GitHub denied this request",
    "PROVIDER_RESPONSE_INVALID": "GitHub response is invalid",
    "PROVIDER_UNAVAILABLE": "GitHub is temporarily unavailable",
    "PROVIDER_CREDENTIAL_REQUIRED": "An active provider credential is required",
    "PROVIDER_CREDENTIAL_INVALID": "Provider credential could not be validated",
    "PROVIDER_HOST_NOT_ALLOWED": "Repository host is not allowed",
    "PROVIDER_CONFIGURATION_INVALID": "Repository provider configuration is invalid",
    "REPOSITORY_DISABLED": "Repository is disabled",
    "BRANCH_NOT_ALLOWED": "Job branch does not match the configured target branch",
    "COMMIT_SHA_INVALID": "Requested commit SHA is invalid",
    "COMMIT_SHA_MISMATCH": "Checked out commit did not match the requested SHA",
    "GIT_AUTHENTICATION_FAILED": "Provider rejected the configured credential",
    "GIT_COMMIT_NOT_FOUND": "Requested commit is not available from the provider",
    "GIT_FETCH_FAILED": "Git fetch failed; retry may succeed",
    "GIT_REDIRECT_NOT_FOLLOWED": "Repository URL redirects and redirects are not followed; register the final URL (for GitLab, add .git)",
    "GIT_EXECUTION_FAILED": "Git could not be started",
    "WORKER_LEASE_EXPIRED": "Worker lease expired before publish",
    "WORKER_FAILED": "Worker failed before publish; retry may succeed",
    "WORKER_FAILED_PERMANENT": "Worker failed with a non-retryable error; see the worker log for this correlation ID",
    "WORKSPACE_LIMIT_EXCEEDED": "Repository exceeds the workspace size or file limits",
    "UPLOAD_PAYLOAD_INVALID": "Manual upload payload is missing or invalid",
}


class WorkerLeaseLost(RuntimeError):
    pass


class WorkerFailure(RuntimeError):
    def __init__(self, code: str, retryable: bool, retry_after: int = 0):
        super().__init__(code)
        self.code = code
        self.retryable = retryable
        self.retry_after = retry_after


@dataclass(frozen=True)
class GitRemote:
    hostname: str
    addresses: tuple[str, ...]


def _token_hash(token: str) -> str:
    import hashlib

    return hashlib.sha256(token.encode("utf-8")).hexdigest()


def _as_utc(value: datetime) -> datetime:
    return value.replace(tzinfo=timezone.utc) if value.tzinfo is None else value


def _backoff(attempt: int, jitter_seconds: int, cap_seconds: int) -> int:
    base = RETRY_DELAYS[min(max(attempt - 1, 0), len(RETRY_DELAYS) - 1)]
    jitter = secrets.randbelow(jitter_seconds + 1) if jitter_seconds else 0
    return min(base + jitter, cap_seconds)


def _drain_stderr(stream, tail: bytearray) -> None:
    while chunk := stream.read(4096):
        tail.extend(chunk)
        if len(tail) > 8192:
            del tail[:-8192]


def _classify_git_failure(stderr: bytearray) -> WorkerFailure:
    message = stderr.decode("utf-8", errors="replace").lower()
    if any(marker in message for marker in (
        "authentication failed", "authentication required", "could not read username",
        "access denied", "http 401", "http 403",
    )):
        return WorkerFailure("GIT_AUTHENTICATION_FAILED", False)
    if any(marker in message for marker in (
        "not our ref", "couldn't find remote ref", "unadvertised object", "remote ref does not exist",
        "reference is not a tree", "not a valid object name",
    )):
        return WorkerFailure("GIT_COMMIT_NOT_FOUND", False)
    # redirects are never followed (`http.followRedirects=false`); a repository URL that
    # redirects (GitLab without `.git`: 301 to `<url>.git/`) fails the same way on every retry
    if re.search(r"returned error: 30[1278]\b", message):
        return WorkerFailure("GIT_REDIRECT_NOT_FOLLOWED", False)
    return WorkerFailure("GIT_FETCH_FAILED", True)


def _run_git(args: list[str], *, cwd: Path | None, env: dict[str, str], lease_lost: threading.Event) -> str:
    try:
        process = subprocess.Popen(
            ["git", *args], cwd=cwd, env=env, stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE if args[-1:] == ["HEAD"] else subprocess.DEVNULL,
            stderr=subprocess.PIPE,
        )
    except OSError as exc:
        raise WorkerFailure("GIT_EXECUTION_FAILED", True) from exc

    stderr_tail = bytearray()

    assert process.stderr is not None
    stderr_thread = threading.Thread(target=_drain_stderr, args=(process.stderr, stderr_tail), daemon=True)
    stderr_thread.start()
    try:
        while process.poll() is None:
            if lease_lost.wait(0.1):
                process.terminate()
                try:
                    process.wait(timeout=2)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait()
                raise WorkerLeaseLost(LEASE_LOST_MESSAGE)
        stdout, _ = process.communicate()
    finally:
        stderr_thread.join(timeout=2)
        process.stderr.close()

    if process.returncode:
        raise _classify_git_failure(stderr_tail)
    return (stdout or b"").decode("ascii", errors="strict").strip()


class GitWorker:
    def __init__(
        self,
        engine,
        projects_root: Path,
        signal_dir: Path,
        *,
        worker_id: str | None = None,
        lease_seconds: int = 60,
        poll_seconds: float = 2,
        heartbeat_seconds: float = 15,
        retry_jitter_seconds: int = 5,
        retry_cap_seconds: int = 900,
        encryption: CredentialEncryptionService | None = None,
        publisher: WorkspacePublisher | None = None,
        git_runner=_run_git,
    ) -> None:
        if lease_seconds < 3 or heartbeat_seconds <= 0 or heartbeat_seconds >= lease_seconds:
            raise ValueError("Heartbeat interval must be shorter than the worker lease")
        if poll_seconds <= 0 or retry_jitter_seconds < 0 or retry_cap_seconds < 1:
            raise ValueError("Invalid worker configuration")
        self.engine = engine
        self.projects_root = projects_root.resolve()
        self.signal_dir = signal_dir.resolve()
        self.worker_id = worker_id or f"{socket.gethostname()}:{os.getpid()}:{secrets.token_hex(8)}"
        self.lease_seconds = lease_seconds
        self.poll_seconds = poll_seconds
        self.heartbeat_seconds = heartbeat_seconds
        self.retry_jitter_seconds = retry_jitter_seconds
        self.retry_cap_seconds = retry_cap_seconds
        self.encryption = encryption or CredentialEncryptionService.from_environment()
        from .repository_runtime import repository_mode
        from .repository_publisher import RepositoryPublisherRouter
        publisher_type = RepositoryPublisherRouter if repository_mode() else WorkspacePublisher
        self.publisher = publisher or publisher_type(
            engine, self.projects_root, self.signal_dir,
            reindex_retry_jitter_seconds=retry_jitter_seconds,
            reindex_retry_cap_seconds=retry_cap_seconds,
            **workspace_limits(),
        )
        self.git_runner = git_runner
        self.network_policy = ProviderNetworkPolicy(
            {item.strip() for item in os.getenv("PROVIDER_ALLOWED_HOSTS", "").split(",") if item.strip()},
            {item.strip() for item in os.getenv("PROVIDER_ALLOWED_NETWORKS", "").split(",") if item.strip()},
        )

    def _recover_expired_leases(self) -> None:
        now = utc_now()
        with Session(self.engine) as db:
            expired = db.scalars(
                select(UpdateJob).where(
                    UpdateJob.status.in_(LEASED_JOB_STATES),
                    UpdateJob.lease_expires_at <= now,
                ).with_for_update(skip_locked=True)
            ).all()
            for job in expired:
                if job.status == "DEPLOYING":
                    pending_intent = db.scalar(select(WorkspacePublishIntent.id).where(
                        WorkspacePublishIntent.job_id == job.id,
                        WorkspacePublishIntent.status != "COMPLETED",
                    ))
                    if pending_intent:
                        continue
                if job.attempt >= job.max_attempts:
                    job.status = "FAILED"
                    job.completed_at = now
                    job.duration_seconds = (now - _as_utc(job.started_at)).total_seconds() if job.started_at else 0
                else:
                    job.status = "WAITING_RETRY"
                    job.available_at = now + timedelta(seconds=_backoff(
                        job.attempt, self.retry_jitter_seconds, self.retry_cap_seconds,
                    ))
                job.error_code = "WORKER_LEASE_EXPIRED"
                job.error_message = ERROR_MESSAGES["WORKER_LEASE_EXPIRED"]
                job.lease_owner = None
                job.lease_token_hash = None
                job.lease_expires_at = None
                job.heartbeat_at = None
                job.updated_at = now
            db.commit()
            for job in expired:
                if job.status == 'FAILED':
                    registry.inc('update_jobs_failed_total', source=job.source)
                    registry.observe('update_duration_seconds', job.duration_seconds or 0, source=job.source, outcome='failure')
                    event('job_lease_exhausted', correlation_id=job.correlation_id, job_id=job.id, state='FAILED')

    def _provider_host_allowed(self, provider: str, hostname: str) -> bool:
        if provider in {"github", "github_public"}:
            return hostname == "github.com"
        if provider in {"gitlab", "github_enterprise"}:
            return hostname in self.network_policy.allowed_hosts
        raise WorkerFailure("PROVIDER_CONFIGURATION_INVALID", False)

    def _address_allowed(self, hostname: str, address: str) -> bool:
        return (
            hostname == "github.com" and self._is_public_address(address)
        ) or self.network_policy.permits_address(hostname, address)

    def _validate_remote(self, repository: Repository) -> GitRemote:
        try:
            parsed = urlsplit(repository.repository_url)
            safe_url = (
                parsed.scheme == "https" and parsed.hostname and parsed.username is None
                and parsed.password is None and not parsed.query and not parsed.fragment
                and parsed.port in (None, 443)
            )
        except ValueError:
            safe_url = False
            parsed = None
        if not safe_url or parsed is None:
            raise WorkerFailure("PROVIDER_HOST_NOT_ALLOWED", False) from None
        hostname = parsed.hostname.lower().rstrip(".")
        if not self._provider_host_allowed(repository.provider, hostname):
            raise WorkerFailure("PROVIDER_HOST_NOT_ALLOWED", False)
        try:
            addresses = {result[4][0] for result in socket.getaddrinfo(hostname, 443, type=socket.SOCK_STREAM)}
        except OSError:
            raise WorkerFailure("GIT_FETCH_FAILED", True) from None
        if not addresses or not all(self._address_allowed(hostname, address) for address in addresses):
            raise WorkerFailure("PROVIDER_HOST_NOT_ALLOWED", False)
        return GitRemote(hostname, tuple(sorted(addresses)))

    @staticmethod
    def _is_public_address(address: str) -> bool:
        import ipaddress

        try:
            return ipaddress.ip_address(address).is_global
        except ValueError:
            return False

    def _load_job(self, lease: JobLease) -> tuple[Repository, str | None, GitRemote | None]:
        with Session(self.engine) as db:
            job = db.get(UpdateJob, lease.job_id)
            repository = db.scalar(
                select(Repository).options(selectinload(Repository.credentials))
                .where(Repository.id == job.repository_id)
            ) if job else None
            if job is None or repository is None:
                raise WorkerFailure("PROVIDER_CONFIGURATION_INVALID", False)
            if not repository.enabled or repository.deleted_at is not None:
                raise WorkerFailure("REPOSITORY_DISABLED", False)
            if job.source == "MANUAL_UPLOAD":
                return self._load_manual_job(job, repository)
            return self._load_git_job(job, repository)

    def _load_manual_job(self, job: UpdateJob, repository: Repository) -> tuple[Repository, None, None]:
        if job.requested_commit_sha is not None or not UPLOAD_DIGEST_PATTERN.fullmatch(job.upload_digest or ""):
            raise WorkerFailure("UPLOAD_PAYLOAD_INVALID", False)
        git_metadata = (repository.repository_url, repository.owner, repository.name, repository.target_branch)
        if repository.provider == "manual" and any(git_metadata):
            raise WorkerFailure("UPLOAD_PAYLOAD_INVALID", False)
        return repository, None, None

    def _load_git_job(self, job: UpdateJob, repository: Repository) -> tuple[Repository, str | None, GitRemote]:
        if repository.provider == "manual":
            raise WorkerFailure("PROVIDER_CONFIGURATION_INVALID", False)
        if not all((repository.repository_url, repository.owner, repository.name, repository.target_branch)):
            raise WorkerFailure("PROVIDER_CONFIGURATION_INVALID", False)
        if job.branch != repository.target_branch:
            raise WorkerFailure("BRANCH_NOT_ALLOWED", False)
        if not SHA_PATTERN.fullmatch(job.requested_commit_sha or ""):
            raise WorkerFailure("COMMIT_SHA_INVALID", False)
        remote = self._validate_remote(repository)
        if repository.provider == "github_public":
            from .webhook_api import _provider_for
            try:
                validate_public_repository_url(repository.repository_url, repository.owner, repository.name)
                asyncio.run(_provider_for(repository, None).verify_public_repository(repository.owner, repository.name))
            except ProviderRequestError as error:
                code = str(error)
                if code not in ERROR_MESSAGES:
                    code = "PROVIDER_CONFIGURATION_INVALID"
                raise WorkerFailure(code, code in {"PROVIDER_RATE_LIMITED", "PROVIDER_UNAVAILABLE"},
                                    error.retry_after or 0) from None
            except ValueError:
                raise WorkerFailure("PROVIDER_CONFIGURATION_INVALID", False) from None
            return repository, None, remote
        credential = next((row for row in repository.credentials if row.is_active), None)
        if credential is None or credential.key_version != self.encryption.key_version:
            raise WorkerFailure("PROVIDER_CREDENTIAL_REQUIRED", False)
        if credential.provider != repository.provider:
            raise WorkerFailure("PROVIDER_CREDENTIAL_INVALID", False)
        try:
            token = self.encryption.decrypt(
                credential_id=credential.id, provider=credential.provider,
                credential_type=credential.credential_type, ciphertext=credential.encrypted_value,
                nonce=credential.nonce, encrypted_dek=credential.encrypted_dek,
                dek_nonce=credential.dek_nonce,
            )
        except (CredentialConfigurationError, CredentialIntegrityError):
            raise WorkerFailure("PROVIDER_CREDENTIAL_INVALID", False) from None
        return repository, token, remote

    def _upload_path(self, repository_id: str, job_id: str) -> Path:
        if not WORKSPACE_ID_PATTERN.fullmatch(repository_id) or not WORKSPACE_ID_PATTERN.fullmatch(job_id):
            raise WorkerFailure("UPLOAD_PAYLOAD_INVALID", False)
        uploads_root = self.projects_root / ".uploads"
        repository_root = uploads_root / repository_id
        payload = repository_root / job_id
        if any(path.is_symlink() for path in (uploads_root, repository_root, payload)):
            raise WorkerFailure("UPLOAD_PAYLOAD_INVALID", False)
        if not payload.is_dir():
            raise WorkerFailure("UPLOAD_PAYLOAD_INVALID", False)
        return payload

    def _cleanup_terminal_uploads(self) -> None:
        with Session(self.engine) as db:
            terminal = db.execute(
                select(UpdateJob.repository_id, UpdateJob.id).where(
                    UpdateJob.source == "MANUAL_UPLOAD",
                    UpdateJob.status.in_(("SUCCESS", "FAILED")),
                    UpdateJob.repository_id.is_not(None),
                )
            ).all()
        for repository_id, job_id in terminal:
            try:
                shutil.rmtree(self._upload_path(repository_id, job_id), ignore_errors=True)
            except WorkerFailure:
                continue

    def _cleanup_orphan_stagings(self) -> int:
        """remove the staging tree of an attempt that can no longer publish.

        A job that lost its lease leaves ``.staging/<repository>/<job>-<attempt>`` behind (it must not touch it
        while another worker might own the job). The tree is removed once the job is terminal, or has moved to a
        later attempt, and no pending publish intent references it. Returns the trees removed.
        """
        from .repository_runtime import repository_mode
        if repository_mode():
            roots = [path for path in self.projects_root.iterdir() if path.is_dir() and not path.is_symlink()
                     and re.fullmatch(r"[0-9a-f-]{36}", path.name)] if self.projects_root.is_dir() else []
        else:
            roots = [self.projects_root]
        candidates = []
        for root in roots:
            staging_root = root / ".staging"
            if not staging_root.is_dir() or staging_root.is_symlink():
                continue
            for parent in staging_root.iterdir():
                if not parent.is_dir() or parent.is_symlink():
                    continue
                for tree in parent.iterdir():
                    match = re.fullmatch(r"([A-Za-z0-9_-]{1,64})-(\d+)", tree.name)
                    if match and tree.is_dir() and not tree.is_symlink():
                        candidates.append((tree, f".staging/{parent.name}/{tree.name}", match.group(1), int(match.group(2))))
        if not candidates:
            return 0
        with Session(self.engine) as db:
            jobs = {row.id: (row.status, row.attempt) for row in db.execute(
                select(UpdateJob.id, UpdateJob.status, UpdateJob.attempt)
                .where(UpdateJob.id.in_({job_id for _, _, job_id, _ in candidates}))).all()}
            pending = set(db.scalars(select(WorkspacePublishIntent.staging_path)
                                     .where(WorkspacePublishIntent.status != "COMPLETED")).all())
        removed = 0
        for tree, relative, job_id, attempt in candidates:
            status, current_attempt = jobs.get(job_id, (None, None))
            if relative in pending or (status in LEASED_JOB_STATES and current_attempt == attempt):
                continue
            shutil.rmtree(tree, ignore_errors=True)
            removed += 1
        return removed

    def _set_status(self, lease: JobLease, status: str, lost: threading.Event) -> None:
        now = utc_now()
        with Session(self.engine) as db:
            result = db.execute(
                update(UpdateJob).where(
                    UpdateJob.id == lease.job_id,
                    UpdateJob.status.in_(("RUNNING", "FETCHING", "CHECKING_OUT")),
                    UpdateJob.attempt == lease.attempt,
                    UpdateJob.lease_owner == lease.worker_id,
                    UpdateJob.lease_token_hash == _token_hash(lease.token),
                    UpdateJob.lease_expires_at > now,
                ).values(status=status, updated_at=now)
            )
            db.commit()
        if result.rowcount != 1 or lost.is_set():
            raise WorkerLeaseLost(LEASE_LOST_MESSAGE)

    def _schedule_failure(self, lease: JobLease, failure: WorkerFailure) -> None:
        now = utc_now()
        with Session(self.engine) as db:
            job = db.scalar(select(UpdateJob).where(UpdateJob.id == lease.job_id).with_for_update())
            if (
                job is None or job.attempt != lease.attempt or job.lease_owner != lease.worker_id
                or job.lease_token_hash != _token_hash(lease.token)
                or job.lease_expires_at is None or _as_utc(job.lease_expires_at) <= now
            ):
                return
            if not failure.retryable or job.attempt >= job.max_attempts:
                job.status = "FAILED"
                job.completed_at = now
                job.duration_seconds = (now - _as_utc(job.started_at)).total_seconds() if job.started_at else 0
            else:
                job.status = "WAITING_RETRY"
                job.available_at = now + timedelta(seconds=max(failure.retry_after, _backoff(
                    job.attempt, self.retry_jitter_seconds, self.retry_cap_seconds,
                )))
            job.error_code = failure.code
            job.error_message = ERROR_MESSAGES[failure.code]
            job.updated_at = now
            # a job waiting for its retry (or failed) holds no Git admission slot: the slot goes
            # back to the other repositories at once and is admitted again at the next claim
            from .repository_runtime import release_slot
            release_slot(db, "git", job)
            job.lease_owner = None
            job.lease_token_hash = None
            job.lease_expires_at = None
            job.heartbeat_at = None
            db.commit()
            event('job_failure', job_id=job.id, correlation_id=job.correlation_id, error_code=failure.code, state=job.status)
            if job.status == 'FAILED':
                registry.inc('update_jobs_failed_total', source=job.source)
                registry.observe('update_duration_seconds', job.duration_seconds or 0, source=job.source, outcome='failure')

    def _stage_path(self, repository_id: str, job_id: str, attempt: int) -> Path:
        if not re.fullmatch(r"[A-Za-z0-9_-]{1,64}", repository_id) or not re.fullmatch(r"[A-Za-z0-9_-]{1,64}", job_id):
            raise WorkerFailure("PROVIDER_CONFIGURATION_INVALID", False)
        from .repository_runtime import repository_mode, scoped_root
        root = scoped_root(self.projects_root, repository_id) if repository_mode() else self.projects_root
        root.mkdir(parents=True, exist_ok=True)
        staging_root = root / ".staging"
        if staging_root.is_symlink():
            raise WorkerFailure("PROVIDER_CONFIGURATION_INVALID", False)
        staging_root.mkdir(mode=0o700, exist_ok=True)
        parent = staging_root / repository_id
        if parent.is_symlink():
            raise WorkerFailure("PROVIDER_CONFIGURATION_INVALID", False)
        parent.mkdir(mode=0o700, exist_ok=True)
        if parent.is_symlink():
            raise WorkerFailure("PROVIDER_CONFIGURATION_INVALID", False)
        return parent / f"{job_id}-{attempt}"

    def _git_environment(self, provider: str, token: str | None, remote: GitRemote) -> dict[str, str]:
        if (provider == "github_public") != (token is None):
            raise WorkerFailure("PROVIDER_CONFIGURATION_INVALID", False)
        username = "x-access-token" if provider in {"github", "github_enterprise"} else "oauth2"
        basic = base64.b64encode(f"{username}:{token}".encode("utf-8")).decode("ascii") if token is not None else None
        environment = {
            "PATH": os.defpath,
            "HOME": "/home/codegraph",
            "LANG": "C.UTF-8",
            "GIT_CONFIG_NOSYSTEM": "1",
            "GIT_CONFIG_GLOBAL": "/dev/null",
            "GIT_TERMINAL_PROMPT": "0",
            "GIT_CONFIG_COUNT": "7",
            "GIT_CONFIG_KEY_0": "http.extraHeader",
            "GIT_CONFIG_VALUE_0": f"Authorization: Basic {basic}",
            "GIT_CONFIG_KEY_1": "http.followRedirects",
            "GIT_CONFIG_VALUE_1": "false",
            "GIT_CONFIG_KEY_2": "protocol.file.allow",
            "GIT_CONFIG_VALUE_2": "never",
            "GIT_CONFIG_KEY_3": "core.hooksPath",
            "GIT_CONFIG_VALUE_3": "/dev/null",
            "GIT_CONFIG_KEY_4": "http.lowSpeedLimit",
            "GIT_CONFIG_VALUE_4": "1024",
            "GIT_CONFIG_KEY_5": "http.lowSpeedTime",
            "GIT_CONFIG_VALUE_5": "30",
        }
        # Repeated host:port entries replace one another in libcurl's DNS cache.
        addresses = ",".join(
            f"[{address}]" if ":" in address else address
            for address in remote.addresses
        )
        environment["GIT_CONFIG_KEY_6"] = "http.curloptResolve"
        environment["GIT_CONFIG_VALUE_6"] = f"{remote.hostname}:443:{addresses}"
        if provider == "github_public":
            # No auth header is configured in anonymous mode.
            environment["GIT_CONFIG_KEY_0"] = "credential.helper"
            environment["GIT_CONFIG_VALUE_0"] = ""
            environment["GIT_CONFIG_COUNT"] = "8"
            environment["GIT_CONFIG_KEY_7"] = "core.askPass"
            environment["GIT_CONFIG_VALUE_7"] = "/bin/false"
        return environment

    def _checkout(
        self, lease: JobLease, repository: Repository, token: str | None, remote: GitRemote, lost: threading.Event,
        staging: Path,
    ) -> Path:
        with Session(self.engine) as db:
            job = db.get(UpdateJob, lease.job_id)
            requested_sha = job.requested_commit_sha.lower()
        if staging.exists():
            shutil.rmtree(staging)
        staging.mkdir(mode=0o700)
        environment = self._git_environment(repository.provider, token, remote)
        self._set_status(lease, "FETCHING", lost)
        self.git_runner(["init", "--quiet", str(staging)], cwd=None, env=environment, lease_lost=lost)
        try:
            self.git_runner(
                ["check-ref-format", "--branch", repository.target_branch],
                cwd=staging, env=environment, lease_lost=lost,
            )
        except WorkerFailure as error:
            if error.code != "GIT_FETCH_FAILED":
                raise
            raise WorkerFailure("BRANCH_NOT_ALLOWED", False) from None
        fetch_started = time.monotonic()
        outcome = 'failure'
        try:
            self.git_runner(
                ["-C", str(staging), "fetch", "--no-tags", "--no-recurse-submodules",
                 repository.repository_url,
                 f"+refs/heads/{repository.target_branch}:refs/remotes/codegraph/{repository.target_branch}"],
                cwd=None, env=environment, lease_lost=lost,
            )
            outcome = 'success'
        finally:
            duration = time.monotonic() - fetch_started
            registry.observe('git_fetch_duration_seconds', duration, provider=repository.provider, outcome=outcome)
            event('git_fetch_completed', correlation_id=job.correlation_id, job_id=job.id,
                  duration_ms=round(duration*1000, 3), state=outcome)
        self._set_status(lease, "CHECKING_OUT", lost)
        self.git_runner(
            ["-C", str(staging), "checkout", "--quiet", "--detach", requested_sha],
            cwd=None, env=environment, lease_lost=lost,
        )
        actual_sha = self.git_runner(
            ["-C", str(staging), "rev-parse", "--verify", "HEAD"],
            cwd=None, env=environment, lease_lost=lost,
        ).lower()
        if actual_sha != requested_sha:
            raise WorkerFailure("COMMIT_SHA_MISMATCH", False)
        git_metadata = staging / ".git"
        if git_metadata.is_symlink() or not git_metadata.is_dir():
            raise WorkerFailure("PROVIDER_CONFIGURATION_INVALID", False)
        shutil.rmtree(git_metadata)
        # internal directory links are skipped, never followed
        skipped = remove_internal_directory_links(staging)
        if skipped:
            logger.info("source directory links skipped: %d (%s)", len(skipped), ", ".join(skipped[:20]))
        return staging

    def _heartbeat_loop(self, lease: JobLease, stop: threading.Event, lost: threading.Event) -> None:
        while not stop.wait(self.heartbeat_seconds):
            registry.beat()
            try:
                with Session(self.engine) as db:
                    if not heartbeat_job(
                        db, lease.job_id, lease.worker_id, lease.token, lease_seconds=self.lease_seconds,
                    ):
                        lost.set()
                        return
            except Exception as error:
                log_worker_error(error, component="git_worker", phase="heartbeat", job_id=lease.job_id,
                                 attempt=lease.attempt, transition="lease_lost")
                lost.set()
                return

    def _job_identity(self, lease: JobLease) -> dict:
        """Correlation identity for a log line; never fails (the database may be the cause)."""
        identity = {"job_id": lease.job_id, "attempt": lease.attempt}
        try:
            with Session(self.engine) as db:
                job = db.get(UpdateJob, lease.job_id)
                if job is not None:
                    identity.update(correlation_id=job.correlation_id, repository_id=job.repository_id)
        except Exception:  # noqa: BLE001,S110 - best effort: the database may be the failing component
            pass
        return identity

    def _unexpected_failure(self, lease: JobLease, error: BaseException, phase: str) -> WorkerFailure:
        """log cause/phase/correlation and classify an error the worker did not anticipate."""
        retryable = is_transient(error)
        code = "WORKER_FAILED" if retryable else "WORKER_FAILED_PERMANENT"
        log_worker_error(error, component="git_worker", phase=phase, error_code=code, **self._job_identity(lease))
        return WorkerFailure(code, retryable)

    def _process_lease(self, lease: JobLease) -> None:
        lost, heartbeat_stop = threading.Event(), threading.Event()
        heartbeat_thread = threading.Thread(
            target=self._heartbeat_loop, args=(lease, heartbeat_stop, lost), daemon=True,
        )
        heartbeat_thread.start()
        failure: WorkerFailure | None = None
        staging: Path | None = None
        publish_pending = False
        phase = "load"
        try:
            repository, token, remote = self._load_job(lease)
            phase = "stage"
            staging = self._stage_path(repository.id, lease.job_id, lease.attempt)
            self._stage_job(lease, repository, token, remote, lost, staging)
            if lost.is_set():
                raise WorkerLeaseLost(LEASE_LOST_MESSAGE)
            phase = "publish"
            publish_pending = not self._publish(lease, staging)
        except WorkerLeaseLost:
            pass
        except WorkerFailure as error:
            failure = error
        except Exception as error:
            failure = self._unexpected_failure(lease, error, phase)
        finally:
            heartbeat_stop.set()
            heartbeat_thread.join(timeout=max(1, self.heartbeat_seconds + 1))

        if failure is not None and not lost.is_set():
            if staging is not None:
                shutil.rmtree(staging, ignore_errors=True)
            self._schedule_failure(lease, failure)
        elif lost.is_set() and not publish_pending and staging is not None:
            shutil.rmtree(staging, ignore_errors=True)

    def _stage_job(
        self, lease: JobLease, repository: Repository, token: str | None, remote: GitRemote | None,
        lost: threading.Event, staging: Path,
    ) -> None:
        if token is None and remote is None:
            payload = self._upload_path(repository.id, lease.job_id)
            self._set_status(lease, "DEPLOYING", lost)
            if staging.exists():
                shutil.rmtree(staging)
            shutil.copytree(payload, staging, symlinks=True)
            return
        if remote is None or (token is None and repository.provider != "github_public"):
            raise WorkerFailure("PROVIDER_CONFIGURATION_INVALID", False)
        self._checkout(lease, repository, token, remote, lost, staging)
        self._set_status(lease, "DEPLOYING", lost)

    def _publish(self, lease: JobLease, staging: Path) -> bool:
        try:
            self.publisher.publish(lease, staging)
            return True
        except WorkspaceLimitExceeded:
            # checked before any publish intent: the same commit can never fit
            raise WorkerFailure("WORKSPACE_LIMIT_EXCEEDED", False) from None
        except Exception as error:
            with Session(self.engine) as db:
                pending_intent = db.scalar(select(WorkspacePublishIntent.id).where(
                    WorkspacePublishIntent.job_id == lease.job_id,
                    WorkspacePublishIntent.status != "COMPLETED",
                ))
                job_status = db.scalar(select(UpdateJob.status).where(UpdateJob.id == lease.job_id))
            if pending_intent or job_status in {"SUCCESS", "FAILED"}:
                # The publish intent owns the outcome: reconciliation completes it, the job is not failed.
                log_worker_error(error, component="git_worker", phase="publish", transition="publish_reconciliation",
                                 **self._job_identity(lease))
                return False
            raise self._unexpected_failure(lease, error, "publish") from None

    def run_once(self) -> bool:
        from .repository_runtime import preflight_runtime_mode
        with Session(self.engine) as runtime_db:
            preflight_runtime_mode(runtime_db)
            runtime_db.commit()
        self.publisher.reconcile_pending()
        if hasattr(self.publisher, "release_deleted_workspaces"):
            self.publisher.release_deleted_workspaces()  # global mode
        self._cleanup_terminal_uploads()
        self._cleanup_orphan_stagings()
        if self.publisher.has_pending_notifications():
            return False
        self._recover_expired_leases()
        with Session(self.engine) as db:
            lease = claim_next_job(db, self.worker_id, lease_seconds=self.lease_seconds)
        if lease is None:
            return False
        with Session(self.engine) as db:
            job = db.get(UpdateJob, lease.job_id)
            queued = _as_utc(job.queued_at)
            registry.observe('queue_wait_duration_seconds', max(0, (utc_now()-queued).total_seconds()), source=job.source)
            event('job_claimed', correlation_id=job.correlation_id, job_id=job.id, repository_id=job.repository_id,
                  attempt=lease.attempt, state='RUNNING')
        self._process_lease(lease)
        self._cleanup_terminal_uploads()
        return True

    def run_forever(self, stop: threading.Event) -> None:
        while not stop.is_set():
            registry.beat()
            try:
                worked = self.run_once()
            except Exception as error:
                # Publisher recovery or database unavailable: the iteration is retried after poll_seconds.
                log_worker_error(error, component="git_worker", phase="iteration",
                                 transition="iteration_deferred")
                worked = False
            if not worked:
                stop.wait(self.poll_seconds)


def main() -> None:
    retention_days()
    dedupe_days()
    database_url = os.getenv("DATABASE_URL", "")
    if not database_url:
        raise RuntimeError("DATABASE_URL is required")
    projects_root = Path(os.getenv("PROJECTS_ROOT", "/projects"))
    signal_dir = Path(os.getenv("SIGNAL_DIR", "/signals"))
    worker = GitWorker(
        get_engine(database_url), projects_root, signal_dir,
        lease_seconds=int(os.getenv("WORKER_LEASE_SECONDS", "60")),
        poll_seconds=float(os.getenv("WORKER_POLL_SECONDS", "2")),
        heartbeat_seconds=float(os.getenv("WORKER_HEARTBEAT_SECONDS", "15")),
        retry_jitter_seconds=int(os.getenv("WORKER_RETRY_JITTER_SECONDS", "5")),
        retry_cap_seconds=int(os.getenv("WORKER_RETRY_CAP_SECONDS", "900")),
    )
    stop = threading.Event()
    import signal

    signal.signal(signal.SIGTERM, lambda *_: stop.set())
    signal.signal(signal.SIGINT, lambda *_: stop.set())
    with Session(worker.engine) as db:
        from .credential_key_check import verify_or_initialize_key_check

        verify_or_initialize_key_check(db, worker.encryption, allow_initialize=False)
    logger.info("Git worker started worker_id=%s", worker.worker_id)
    server = start_exporter(worker.engine, projects_root, signal_dir, 'worker') if os.getenv('OPERATIONS_ENABLED', 'false').lower() == 'true' else None
    registry.beat()
    from .index_jobs import IndexWorker

    index_worker = IndexWorker(worker.engine, projects_root, worker_id=worker.worker_id + ":index",
                               lease_seconds=worker.lease_seconds, heartbeat_seconds=worker.heartbeat_seconds)
    index_thread = threading.Thread(target=index_worker.run_forever, args=(stop,), name="index-worker")
    index_thread.start()
    try:
        worker.run_forever(stop)
    finally:
        stop.set()
        index_thread.join()
        if server:
            server.shutdown()
            server.server_close()


if __name__ == "__main__":
    configure_logging('worker')
    main()
