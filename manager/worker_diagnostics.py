# Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
"""diagnosable, redacted and classified worker errors.

The workers used to catch ``Exception`` and keep only the exception type; every unexpected error became a
retryable ``WORKER_FAILED`` (Git worker) or ``INDEX_MCP_UNAVAILABLE`` (index worker). This module gives both
workers one way to

* classify an unexpected error as transient (a later attempt may succeed) or permanent;
* describe it with secret-free fields: exception type and cause chain, the innermost manager frame,
  ``errno``/SQLSTATE and a strictly redacted, bounded message;
* emit it as a structured ``worker_error`` event through ``operations.event`` (allowlisted fields only).

Redaction follows the project rule that logs carry codes and correlation, never secrets: URLs keep only
scheme and host, userinfo, credential-like assignments, authorization schemes, provider token prefixes,
PEM blocks and any long opaque string are replaced; database errors never log their message (it may carry
SQL parameters), only the SQLSTATE.
"""
from __future__ import annotations

import errno
import logging
import os
import re
import traceback
from pathlib import Path
from urllib.parse import urlsplit

from sqlalchemy import exc as sa_exc

from .operations import event

_PACKAGE = Path(__file__).resolve().parent
_MAX_DETAIL = 300
_MAX_CHAIN = 5
# OSError is environmental (disk, network, descriptors) and transient by default; these errno values
# describe a configuration or filesystem layout problem that a later attempt cannot fix.
PERMANENT_ERRNOS = frozenset({
    errno.EACCES, errno.EPERM, errno.EROFS, errno.EXDEV, errno.ENAMETOOLONG, errno.ELOOP,
    errno.EINVAL, errno.ENOTDIR, errno.EISDIR, errno.ENOEXEC,
})
_URL = re.compile(r"\b[a-zA-Z][a-zA-Z0-9+.-]{1,15}://[^\s'\"<>]+")
_PEM = re.compile(r"-----BEGIN [^-]{1,64}-----.*?(?:-----END [^-]{1,64}-----|\Z)", re.DOTALL)
_USERINFO = re.compile(r"[^\s/@:'\"]+:[^\s/@'\"]+@")
_ASSIGNMENT = re.compile(
    r"(?i)([\w.-]*(?:password|passwd|pwd|secret|token|api[_-]?key|apikey|authorization|cookie|"
    r"credential|private[_-]?key|session|signature|dek|nonce)[\w.-]*)(\s*[=:]\s*)(\"[^\"]*\"|'[^']*'|\S+)")
_SCHEME = re.compile(r"(?i)\b(bearer|basic|token|digest)\s+[A-Za-z0-9._~+/=-]{4,}")
_PROVIDER_TOKEN = re.compile(r"\b(?:gh[pousr]_|github_pat_|glpat-|xox[abprs]-)[A-Za-z0-9_-]+")
_OPAQUE = re.compile(r"[A-Za-z0-9+/_=-]{32,}")
_CONTROL = re.compile(r"[\x00-\x1f\x7f]+")


def _safe_url(match: re.Match) -> str:
    try:
        parts = urlsplit(match.group(0))
        host = parts.hostname or ""
    except ValueError:
        return "<url>"
    return f"{parts.scheme}://{host}/<redacted>" if host else "<url>"


def redact(text: str) -> str:
    """Return a bounded single-line version of ``text`` without credentials or opaque tokens."""
    value = _PEM.sub("<redacted>", str(text))
    value = _URL.sub(_safe_url, value)
    value = _USERINFO.sub("<redacted>@", value)
    value = _SCHEME.sub(lambda match: f"{match.group(1)} <redacted>", value)
    value = _ASSIGNMENT.sub(lambda match: f"{match.group(1)}{match.group(2)}<redacted>", value)
    value = _PROVIDER_TOKEN.sub("<redacted>", value)
    value = _OPAQUE.sub("<redacted>", value)
    value = _CONTROL.sub(" ", value).strip()
    return value if len(value) <= _MAX_DETAIL else value[:_MAX_DETAIL - 1] + "…"


def _chain(error: BaseException) -> list[BaseException]:
    seen, items, current = set(), [], error
    while current is not None and id(current) not in seen and len(items) < _MAX_CHAIN:
        seen.add(id(current))
        items.append(current)
        current = current.__cause__ or (None if current.__suppress_context__ else current.__context__)
    return items


def is_transient(error: BaseException) -> bool:
    """True when a later attempt of the same job may succeed (infrastructure, not content or code).

    Errors with an explicit ``retryable`` flag (``WorkerFailure``, ``WorkspacePublishError``) keep it.
    Database connectivity, timeouts, connection errors, memory pressure and OSError outside
    ``PERMANENT_ERRNOS`` are transient. Anything else (programming or data errors such as ValueError,
    KeyError, TypeError, IntegrityError) is permanent: the same input fails the same way, so retrying only
    delays the diagnosis (E-16: four identical retries masked a deterministic publisher error).
    """
    for item in _chain(error):
        explicit = getattr(item, "retryable", None)
        if isinstance(explicit, bool):
            return explicit
        if isinstance(item, (sa_exc.OperationalError, sa_exc.InterfaceError, sa_exc.DisconnectionError,
                             sa_exc.TimeoutError)):
            return True
        if isinstance(item, sa_exc.DBAPIError) and item.connection_invalidated:
            return True
        if isinstance(item, (TimeoutError, ConnectionError, MemoryError)):
            return True
        if isinstance(item, OSError):
            return item.errno not in PERMANENT_ERRNOS
    return False


def _origin(error: BaseException) -> str | None:
    frames = traceback.extract_tb(error.__traceback__) if error.__traceback__ else []
    for frame in reversed(frames):
        try:
            relative = Path(frame.filename).resolve().relative_to(_PACKAGE.parent)
        except ValueError:
            continue
        module = ".".join(relative.with_suffix("").parts)
        return f"{module}:{frame.name}:{frame.lineno}"
    return None


def describe(error: BaseException) -> dict:
    """Secret-free fields that identify the cause of ``error``."""
    chain = _chain(error)
    fields = {
        "error_kind": type(error).__name__,
        "error_chain": ">".join(type(item).__name__ for item in chain),
        "retryable": is_transient(error),
    }
    origin = _origin(error)
    if origin:
        fields["error_origin"] = origin
    database = next((item for item in chain if isinstance(item, sa_exc.DBAPIError)), None)
    if database is not None:
        # SQL text and parameters may contain secrets or ciphertext: only the SQLSTATE is logged.
        state = getattr(database.orig, "sqlstate", None) or getattr(database.orig, "pgcode", None)
        if isinstance(state, str) and re.fullmatch(r"[0-9A-Z]{5}", state):
            fields["sqlstate"] = state
    else:
        detail = redact(str(error))
        if detail:
            fields["error_detail"] = detail
    os_error = next((item for item in chain if isinstance(item, OSError) and item.errno is not None), None)
    if os_error is not None:
        fields["errno"] = errno.errorcode.get(os_error.errno, str(os_error.errno))
    return fields


def log_worker_error(error: BaseException, *, component: str, phase: str, error_code: str | None = None,
                     **identity) -> dict:
    """Emit one structured, redacted ``worker_error`` event and return the described fields."""
    fields = describe(error)
    event("worker_error", level=logging.ERROR, component=component, phase=phase, error_code=error_code,
          worker_pid=os.getpid(), **{key: value for key, value in identity.items() if value is not None},
          **fields)
    return fields
