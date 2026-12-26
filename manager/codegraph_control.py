# Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
import os
import secrets
import time
import re
from pathlib import Path


# the lock a builder holds for its whole life, in the signals directory of its repository
BUILDER_LOCK = "builder.lock"


class CodeGraphQuiesceError(RuntimeError):
    pass


class CodeGraphQuiesceBusy(CodeGraphQuiesceError):
    pass


class CodeGraphQuiesceTimeout(CodeGraphQuiesceError):
    pass


def request_codegraph_quiescence(
    signal_dir: Path,
    timeout_seconds: float = 60,
    poll_interval_seconds: float = 0.1,
    *,
    request_id: str | None = None,
    release_on_timeout: bool = True,
) -> str:
    if timeout_seconds <= 0 or poll_interval_seconds <= 0:
        raise ValueError("quiesce timeout and polling interval must be positive")

    signal_dir.mkdir(parents=True, exist_ok=True)
    request_path = signal_dir / "quiesce-request"
    request_id = request_id or secrets.token_hex(16)
    if not re.fullmatch(r"[a-f0-9]{32}", request_id):
        raise ValueError("invalid quiesce request ID")
    temporary_path = signal_dir / f".quiesce-request-{request_id}.tmp"

    try:
        with temporary_path.open("x", encoding="ascii") as temporary_file:
            temporary_file.write(request_id)
            temporary_file.flush()
            os.fsync(temporary_file.fileno())
        os.chmod(temporary_path, 0o600)
        os.link(temporary_path, request_path)
        _sync_signal_directory(signal_dir)
    except FileExistsError as error:
        raise CodeGraphQuiesceBusy("another CodeGraph quiesce request is active") from error
    finally:
        temporary_path.unlink(missing_ok=True)

    return wait_for_codegraph_quiescence(
        signal_dir, request_id, timeout_seconds, poll_interval_seconds,
        release_on_timeout=release_on_timeout,
    )


def wait_for_codegraph_quiescence(
    signal_dir: Path,
    request_id: str,
    timeout_seconds: float = 60,
    poll_interval_seconds: float = 0.1,
    *,
    release_on_timeout: bool = False,
) -> str:
    if timeout_seconds <= 0 or poll_interval_seconds <= 0:
        raise ValueError("quiesce timeout and polling interval must be positive")
    if not re.fullmatch(r"[a-f0-9]{32}", request_id):
        raise ValueError("invalid quiesce request ID")
    request_path = signal_dir / "quiesce-request"
    ack_path = signal_dir / "quiesce-ack"
    deadline = time.monotonic() + timeout_seconds
    while True:
        if _read_request_token(request_path) != request_id:
            raise CodeGraphQuiesceError("CodeGraph quiesce request was replaced before acknowledgment")
        if _read_request_token(ack_path) == request_id or no_builder(signal_dir):
            return request_id

        remaining = deadline - time.monotonic()
        if remaining <= 0:
            if release_on_timeout:
                release_codegraph_quiescence(signal_dir, request_id)
            raise CodeGraphQuiesceTimeout("CodeGraph did not acknowledge quiescence before timeout")
        time.sleep(min(poll_interval_seconds, remaining))


def no_builder(signal_dir: Path) -> bool:
    """true when the builder is a Job and none is alive: there is nobody to ask for a pause.

    A builder takes its lock before it reads the signals, and the pause has been written before this look: one that
    starts later finds it and waits. Without the lock file the builder is always on, and only it can answer.
    """
    try:
        import fcntl
        descriptor = os.open(signal_dir / BUILDER_LOCK, os.O_RDONLY | os.O_NOFOLLOW)
    except (ImportError, OSError):
        return False
    try:
        fcntl.flock(descriptor, fcntl.LOCK_SH | fcntl.LOCK_NB)
        return True
    except OSError:
        return False
    finally:
        os.close(descriptor)


def builder_presence(signal_dir: Path) -> str:
    """`always_on`, or for a builder that is a Job `running` / `off`."""
    if not (signal_dir / BUILDER_LOCK).exists():
        return "always_on"
    return "off" if no_builder(signal_dir) else "running"


def release_codegraph_quiescence(signal_dir: Path, request_id: str) -> bool:
    request_path = signal_dir / "quiesce-request"
    if _read_request_token(request_path) != request_id:
        return False
    try:
        request_path.unlink()
        _sync_signal_directory(signal_dir)
    except FileNotFoundError:
        return False
    return True


def _read_request_token(path: Path) -> str:
    try:
        return path.read_text(encoding="ascii").strip()
    except (OSError, UnicodeError):
        return ""


def _sync_signal_directory(path: Path) -> None:
    if os.name == "posix":
        descriptor = os.open(path, os.O_RDONLY)
        try:
            os.fsync(descriptor)
        finally:
            os.close(descriptor)