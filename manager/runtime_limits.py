# Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
"""effective size and file limits shared by the API, the upload path and the worker.

Two distinct limit families exist and must never be confused (E-17):

* upload limits (``MAX_UPLOAD_SIZE_MB``, ``MAX_EXTRACTED_SIZE_MB``, fixed file count) bound a manual
  archive upload and its extraction in the manager API;
* workspace limits (``WORKSPACE_MAX_SIZE_MB``, ``WORKSPACE_MAX_FILES``) bound every published workspace,
  whatever its source (Git sync or upload), and are enforced by the workspace publisher in the worker.
"""
from __future__ import annotations

import os

MIB = 1024 * 1024
UPLOAD_MAX_EXTRACTED_FILES = 200000
# (author 2026-10-25: «portalo a 40gb»): 40 GiB for the archive, its extraction and the
# published workspace that has to hold it.
UPLOAD_DEFAULT_MAX_SIZE_MB = 40960
UPLOAD_DEFAULT_MAX_EXTRACTED_SIZE_MB = 40960
WORKSPACE_DEFAULT_MAX_SIZE_MB = 40960
WORKSPACE_DEFAULT_MAX_FILES = 200000


def _positive(name: str, default: int) -> int:
    raw = os.getenv(name, "") or str(default)
    if not raw.isdigit() or int(raw) < 1:
        raise ValueError(f"{name} must be a positive integer")
    return int(raw)


def workspace_limits() -> dict[str, int]:
    """publisher limits from WORKSPACE_MAX_SIZE_MB / WORKSPACE_MAX_FILES."""
    return {
        "max_bytes": _positive("WORKSPACE_MAX_SIZE_MB", WORKSPACE_DEFAULT_MAX_SIZE_MB) * MIB,
        "max_files": _positive("WORKSPACE_MAX_FILES", WORKSPACE_DEFAULT_MAX_FILES),
    }


def upload_limits() -> dict[str, int]:
    """Upload limits exactly as the manager API applies them (``manager.app`` parses them with int())."""
    return {
        "max_upload_size_mb": int(os.getenv("MAX_UPLOAD_SIZE_MB", str(UPLOAD_DEFAULT_MAX_SIZE_MB))),
        "max_extracted_size_mb": int(os.getenv("MAX_EXTRACTED_SIZE_MB", str(UPLOAD_DEFAULT_MAX_EXTRACTED_SIZE_MB))),
        "max_extracted_files": UPLOAD_MAX_EXTRACTED_FILES,
    }
