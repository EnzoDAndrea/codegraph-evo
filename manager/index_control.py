# Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
from __future__ import annotations

import asyncio
import json
import os
import re
from datetime import datetime, timezone
from pathlib import Path
from urllib.parse import urlsplit
from uuid import UUID

import httpx
from mcp import ClientSession
from mcp.client.streamable_http import streamablehttp_client


# `embeddings_small` is the alias served by the embedding service.
INDEX_MODELS = frozenset({"graph-only", "bge-small", "jina-code-v2", "granite-97m", "embeddings_small"})


class IndexControlError(Exception):
    def __init__(self, code: str):
        self.code = code
        super().__init__(code)


def _group_error_code(error: BaseException) -> str:
    allowed = {"INDEX_LEASE_EXPIRED", "INDEX_MCP_INVALID_RESPONSE", "INDEX_MCP_TIMEOUT",
               "INDEX_MCP_UNAVAILABLE", "INDEX_MCP_NOT_CONFIGURED"}
    pending = [error]
    codes = set()
    unknown = False
    while pending:
        current = pending.pop()
        if isinstance(current, BaseExceptionGroup):
            pending.extend(current.exceptions)
        elif isinstance(current, IndexControlError) and current.code in allowed:
            codes.add(current.code)
        elif isinstance(current, TimeoutError):
            codes.add("INDEX_MCP_TIMEOUT")
        else:
            unknown = True
    return codes.pop() if len(codes) == 1 and not unknown else "INDEX_MCP_UNAVAILABLE"


def _configuration() -> tuple[str, str]:
    try:
        endpoint = os.environ["CODEGRAPH_MCP_URL"]
        parsed = urlsplit(endpoint)
        if (parsed.scheme not in {"http", "https"} or not parsed.hostname
                or parsed.username or parsed.password or parsed.query or parsed.fragment):
            raise ValueError
        key_path = Path(os.environ["CODEGRAPH_MCP_API_KEY_FILE"])
        if not key_path.is_absolute() or key_path.resolve().is_relative_to(Path(__file__).resolve().parent.parent):
            raise ValueError
        with key_path.open("rb") as key_file:
            key_bytes = key_file.read(4097)
        key = key_bytes.decode("ascii").strip()
        if not key or len(key_bytes) > 4096 or any(ord(char) < 33 or ord(char) > 126 for char in key):
            raise ValueError
        return endpoint, key
    except (KeyError, OSError, UnicodeError, ValueError):
        raise IndexControlError("INDEX_MCP_NOT_CONFIGURED") from None


def validate_configuration() -> None:
    if os.getenv("CODEGRAPH_EXPECTED_MODEL", "") not in INDEX_MODELS:
        raise IndexControlError("INDEX_MCP_NOT_CONFIGURED")
    _configuration()


class _NoRedirectClient(httpx.AsyncClient):
    async def send(self, request, **kwargs):
        kwargs["follow_redirects"] = False
        response = await super().send(request, **kwargs)
        if response.is_redirect:
            await response.aclose()
            raise IndexControlError("INDEX_MCP_UNAVAILABLE")
        return response


def _http_client(headers=None, timeout=None, auth=None) -> httpx.AsyncClient:
    return _NoRedirectClient(headers=headers, timeout=timeout, auth=auth,
                             follow_redirects=False, trust_env=False)


async def _call_tool(name: str, arguments: dict, timeout_seconds: float, on_send=None) -> dict:
    from .repository_runtime import current_repository
    if current_repository():
        arguments = dict(arguments, repositoryId=current_repository())
    endpoint, key = _configuration()
    try:
        async with asyncio.timeout(timeout_seconds):
            async with streamablehttp_client(
                endpoint, headers={"X-API-Key": key}, timeout=timeout_seconds, sse_read_timeout=timeout_seconds,
                httpx_client_factory=_http_client,
            ) as (read_stream, write_stream, _session_id):
                async with ClientSession(read_stream, write_stream) as session:
                    async with asyncio.timeout(10):
                        await session.initialize()
                    if on_send is not None and not on_send():
                        raise IndexControlError("INDEX_LEASE_EXPIRED")
                    result = await session.call_tool(name, arguments)
                    if result.isError:
                        raise IndexControlError("INDEX_MCP_INVALID_RESPONSE")
                    if isinstance(result.structuredContent, dict):
                        return result.structuredContent
                    if len(result.content) != 1 or result.content[0].type != "text":
                        raise IndexControlError("INDEX_MCP_INVALID_RESPONSE")
                    text = result.content[0].text
                    if len(text) > 1_048_576:
                        raise IndexControlError("INDEX_MCP_INVALID_RESPONSE")
                    payload = json.loads(text)
                    if not isinstance(payload, dict):
                        raise IndexControlError("INDEX_MCP_INVALID_RESPONSE")
                    return payload
    except TimeoutError:
        raise IndexControlError("INDEX_MCP_TIMEOUT") from None
    except IndexControlError:
        raise
    except Exception as error:
        raise IndexControlError(_group_error_code(error)) from None


async def read_index_status() -> dict:
    return await _call_tool("codegraph_get_index_status", {}, 10)


async def read_index_operation(operation_id: str) -> dict:
    return await _call_tool("codegraph_get_index_operation", {"operationId": operation_id}, 10)


async def run_index_operation(arguments: dict, on_send) -> dict:
    return await _call_tool("codegraph_reindex_workspace", arguments, 600, on_send)


def _sha(value):
    return value if isinstance(value, str) and re.fullmatch(r"[0-9a-f]{40}(?:[0-9a-f]{24})?", value) else None


def _number(value, minimum=0):
    return value if type(value) is int and minimum <= value <= 2**63 - 1 else None


def _timestamp(value):
    value = _number(value, 1)
    if value is None:
        return None
    try:
        return datetime.fromtimestamp(value, timezone.utc).isoformat()
    except (OverflowError, OSError, ValueError):
        return None


def project_index_status(repository_id: str, provider: str, expected_path: str,
                         published: dict | None, payload: dict) -> dict:
    response = {
        "repositoryId": repository_id, "observedAt": datetime.now(timezone.utc).isoformat(),
        "status": "unknown", "reasonCode": "INDEX_EVIDENCE_INCOMPLETE",
        "published": published, "indexed": None, "engine": None, "rebuildVerified": False,
    }
    served = payload.get("queryGeneration")
    if "queryGeneration" in payload:
        response.update(queryAvailable=False, queryGeneration=None)
    if isinstance(served, dict):
        generation = served.get("servedGeneration")
        try:
            valid = isinstance(generation, str) and str(UUID(generation)) == generation
        except (ValueError, TypeError, AttributeError):
            valid = False
        if valid and served.get("servedModelProfile") in INDEX_MODELS:
            response["queryAvailable"] = payload.get("queryAvailable") is True
            response["queryGeneration"] = {
                "servedGeneration": generation,
                "servedTargetRevision": _number(served.get("servedTargetRevision"), 1),
                "latestTargetRevision": _number(served.get("latestTargetRevision"), 1),
                "servedModelProfile": served["servedModelProfile"],
                "freshness": served.get("freshness") if served.get("freshness") in {"aligned", "stale", "unknown"} else "unknown",
                "observedAt": _timestamp(int(served["observedAt"])) if type(served.get("observedAt")) in (int, float)
                    and 0 < served["observedAt"] < 2**63 else None,
            }
    engine = payload.get("engine")
    if isinstance(engine, dict):
        version = engine.get("version")
        revision = engine.get("revision")
        response["engine"] = {
            "version": version if isinstance(version, str) and re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+(?:[-+][A-Za-z0-9.]+)?", version) and len(version) <= 64 else None,
            "sourceRevision": _sha(engine.get("sourceRevision")),
            "revision": revision if isinstance(revision, str) and re.fullmatch(r"[0-9a-f]{7,64}", revision) else None,
        }
    workspaces = payload.get("workspaces")
    if not isinstance(workspaces, list):
        response.update(status="unavailable", reasonCode="INDEX_MCP_INVALID_RESPONSE")
        return response
    matches = [workspace for workspace in workspaces
               if isinstance(workspace, dict) and workspace.get("path") == expected_path]
    if len(matches) != 1:
        response["reasonCode"] = "INDEX_WORKSPACE_NOT_UNIQUE"
        return response
    workspace = matches[0]
    freshness = workspace.get("freshness")
    timestamp = _timestamp(workspace.get("indexed_at_unix"))
    generation = _number(payload.get("generation"), 1)
    commit_sha = _sha(workspace.get("revision_before"))
    response["indexed"] = {
        "commitSha": commit_sha,
        "publishGeneration": _number(workspace.get("publish_generation"), 1) if freshness == "aligned" else None,
        "indexGeneration": generation, "indexedAt": timestamp,
        "fileCount": _number(workspace.get("indexed_file_count")),
    }
    if provider == "manual":
        response["reasonCode"] = "INDEX_MANUAL_UNVERIFIABLE"
        return response
    if published is None:
        response["reasonCode"] = "INDEX_NO_PUBLISHED_VERSION"
        return response
    identity_matches = (
        workspace.get("repository_id") == repository_id
        and workspace.get("job_id") == published["jobId"]
        and workspace.get("publish_generation") == published["generation"]
    )
    if freshness == "stale" or not identity_matches or (commit_sha and commit_sha != published["commitSha"]):
        response.update(status="stale", reasonCode="INDEX_PUBLISHED_VERSION_MISMATCH")
    elif (freshness == "aligned" and commit_sha and commit_sha == published["commitSha"]
          and workspace.get("source_stable") is True and workspace.get("dirty_at_index") is False
          and generation is not None and timestamp is not None
          and response["indexed"]["fileCount"] is not None):
        response.update(status="aligned", reasonCode="INDEX_ALIGNED")
    return response
