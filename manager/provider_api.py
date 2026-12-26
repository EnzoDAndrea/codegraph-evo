# Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
from __future__ import annotations

import asyncio
import ipaddress
import json
import re
import time
import math
import os
from datetime import datetime, timezone
from email.utils import parsedate_to_datetime
from urllib.parse import quote, urlsplit

import aiohttp
from aiohttp.abc import AbstractResolver
from aiohttp.resolver import ThreadedResolver

GITHUB_API_HOST = "api.github.com"


class ProviderNetworkPolicy:
    def __init__(self, allowed_hosts: set[str], allowed_networks: set[str] | None = None) -> None:
        self.allowed_hosts = {host.lower().rstrip(".") for host in allowed_hosts}
        self.allowed_networks = tuple(ipaddress.ip_network(network) for network in (allowed_networks or set()))

    def validate_url(self, url: str) -> str:
        parsed = urlsplit(url)
        hostname = (parsed.hostname or "").lower().rstrip(".")
        if (
            parsed.scheme != "https"
            or not hostname
            or hostname not in self.allowed_hosts | {GITHUB_API_HOST}
            or parsed.username is not None
            or parsed.password is not None
            or parsed.query
            or parsed.fragment
            or parsed.port not in (None, 443)
        ):
            raise ValueError("Provider endpoint is not allowed")
        try:
            ipaddress.ip_address(hostname)
        except ValueError:
            pass
        else:
            raise ValueError("Provider endpoint is not allowed")
        return hostname

    def permits_address(self, hostname: str, address: str) -> bool:
        try:
            resolved = ipaddress.ip_address(address)
        except ValueError:
            return False
        hostname = hostname.lower().rstrip(".")
        if hostname not in self.allowed_hosts | {GITHUB_API_HOST}:
            return False
        if resolved.is_global:
            return True
        return hostname != GITHUB_API_HOST and any(resolved in network for network in self.allowed_networks)


class PolicyResolver(AbstractResolver):
    def __init__(self, policy: ProviderNetworkPolicy, delegate: AbstractResolver | None = None) -> None:
        self.policy = policy
        self.delegate = delegate or ThreadedResolver()

    async def resolve(self, host: str, port: int = 0, family: int = 0) -> list[dict]:
        records = await self.delegate.resolve(host, port, family)
        if not records or any(not self.policy.permits_address(host, record["host"]) for record in records):
            raise ValueError("Provider DNS target is not allowed")
        return records

    async def close(self) -> None:
        await self.delegate.close()


class ProviderRequestError(RuntimeError):
    def __init__(self, code: str, retry_after: int | None = None):
        super().__init__(code)
        self.retry_after = retry_after


def github_rate_limit_delay(status: int, headers, body: bytes) -> int | None:
    if status not in (403, 429):
        return None
    message = ""
    try:
        data = json.loads(body)
        if isinstance(data, dict) and isinstance(data.get("message"), str):
            message = data["message"].lower()
    except (ValueError, UnicodeDecodeError):
        pass
    if not (status == 429 or headers.get("X-RateLimit-Remaining") == "0"
            or headers.get("Retry-After") is not None
            or "rate limit" in message or "secondary limit" in message):
        return None
    delays = []
    retry = headers.get("Retry-After")
    if retry:
        try:
            seconds = float(retry)
        except ValueError:
            try:
                seconds = (parsedate_to_datetime(retry) - datetime.now(timezone.utc)).total_seconds()
            except (ValueError, TypeError, OverflowError):
                seconds = 0
        if math.isfinite(seconds):
            delays.append(max(1, math.ceil(seconds)))
    if headers.get("X-RateLimit-Remaining") == "0":
        try:
            seconds = float(headers.get("X-RateLimit-Reset", "")) - time.time()
            if math.isfinite(seconds):
                delays.append(max(1, math.ceil(seconds)))
        except (ValueError, OverflowError):
            pass
    return max(delays, default=60)


class ProviderOutcomeUnknown(ProviderRequestError):
    pass


async def _read_provider_body(content) -> bytes:
    body = bytearray()
    while len(body) <= 65536:
        chunk = await content.read(65537 - len(body))
        if not chunk:
            return bytes(body)
        body.extend(chunk)
    raise ProviderRequestError("PROVIDER_RESPONSE_TOO_LARGE")


class ProviderTransport:
    def __init__(self, policy: ProviderNetworkPolicy) -> None:
        self.policy = policy

    async def request(
        self,
        method: str,
        url: str,
        headers: dict[str, str],
        payload: dict | None = None,
        params: dict[str, int] | None = None,
    ) -> dict | list[dict]:
        self.policy.validate_url(url)
        if params not in (None, {"per_page": 100}) or (params and method != "GET"):
            raise ValueError("Provider pagination is not allowed")
        connector = aiohttp.TCPConnector(
            resolver=PolicyResolver(self.policy), use_dns_cache=False, force_close=True, ssl=True,
        )
        timeout = aiohttp.ClientTimeout(total=10, sock_connect=4)
        try:
            async with (
                aiohttp.ClientSession(
                    connector=connector, timeout=timeout, trust_env=False, cookie_jar=aiohttp.DummyCookieJar(),
                ) as client,
                client.request(method, url, headers=headers, json=payload, params=params, allow_redirects=False)
                as response,
            ):
                if 300 <= response.status < 400:
                    raise ProviderRequestError("PROVIDER_REDIRECT_BLOCKED")
                if urlsplit(url).hostname == GITHUB_API_HOST and response.status in (403, 429):
                    rate_body = await _read_provider_body(response.content)
                    delay = github_rate_limit_delay(response.status, response.headers, rate_body[:65536])
                    if delay is not None:
                        raise ProviderRequestError("PROVIDER_RATE_LIMITED", delay)
                if response.status in (401, 403):
                    raise ProviderRequestError("PROVIDER_PERMISSION_DENIED")
                if response.status == 404:
                    raise ProviderRequestError("PROVIDER_NOT_FOUND")
                if response.status >= 500:
                    if method in {"POST", "PUT", "PATCH", "DELETE"}:
                        raise ProviderOutcomeUnknown("PROVIDER_OUTCOME_UNKNOWN")
                    raise ProviderRequestError("PROVIDER_UNAVAILABLE")
                if response.status >= 400:
                    raise ProviderRequestError("PROVIDER_REQUEST_FAILED")
                if response.status == 204:
                    return {}
                body = await _read_provider_body(response.content)
                try:
                    data = json.loads(body)
                except (ValueError, UnicodeDecodeError):
                    raise ProviderRequestError("PROVIDER_RESPONSE_INVALID") from None
                if not isinstance(data, (dict, list)):
                    raise ProviderRequestError("PROVIDER_RESPONSE_INVALID")
                return data
        except (asyncio.TimeoutError, aiohttp.ClientError, ValueError):
            if method in {"POST", "PUT", "PATCH", "DELETE"}:
                raise ProviderOutcomeUnknown("PROVIDER_OUTCOME_UNKNOWN") from None
            raise ProviderRequestError("PROVIDER_UNAVAILABLE") from None


def validate_callback(url: str) -> None:
    parsed = urlsplit(url)
    # plain HTTP (any port) only by explicit installation choice.
    insecure = parsed.scheme == "http" and os.getenv("WEBHOOK_ALLOW_HTTP", "false") == "true"
    if (
        not (parsed.scheme == "https" or insecure) or not parsed.hostname or parsed.username or parsed.password
        or parsed.query or parsed.fragment or (not insecure and parsed.port not in (None, 443))
    ):
        raise ValueError("Webhook callback must use HTTPS")


def _path_component(value: str) -> str:
    if not re.fullmatch(r"[A-Za-z0-9_.-]{1,200}", value) or value in {".", ".."}:
        raise ValueError("Invalid repository identity")
    return value


def _remote_id(response: dict) -> str:
    hook_id = response.get("id")
    if not isinstance(hook_id, int) or isinstance(hook_id, bool) or hook_id <= 0:
        raise ProviderRequestError("PROVIDER_RESPONSE_INVALID")
    return str(hook_id)


def validate_public_repository_url(url: str, owner: str, name: str) -> None:
    _path_component(owner)
    _path_component(name)
    parsed = urlsplit(url)
    expected = f"/{owner}/{name}".casefold()
    if (parsed.scheme != "https" or parsed.hostname != "github.com"
            or parsed.username is not None or parsed.password is not None
            or parsed.query or parsed.fragment or parsed.port not in (None, 443)
            or parsed.path.rstrip("/").casefold() not in {expected, expected + ".git"}):
        raise ValueError("GitHub public requires a matching HTTPS github.com repository URL")


class RepositoryUrlMismatch(ValueError):
    """the repository URL cannot be synchronized with the declared provider, owner and name."""

    def __init__(self, code: str) -> None:
        super().__init__(code)
        self.code = code


def validate_repository_url(provider: str, url: str, owner: str, name: str) -> None:
    """provider coherent with the host and owner/name equal to the URL path, for every provider.

    GitLab owners may contain subgroups (``group/subgroup``); a trailing ``.git`` or ``/`` is accepted.
    """
    parsed = urlsplit(url)
    if (parsed.scheme != "https" or not parsed.hostname or parsed.username is not None or parsed.password is not None
            or parsed.query or parsed.fragment or parsed.port not in (None, 443)):
        raise RepositoryUrlMismatch("REPOSITORY_URL_MISMATCH")
    on_github = parsed.hostname.casefold() == "github.com"
    if on_github != (provider in {"github", "github_public"}):
        raise RepositoryUrlMismatch("REPOSITORY_PROVIDER_HOST_MISMATCH")
    segments = [segment for segment in owner.strip("/").split("/")] if provider == "gitlab" else [owner]
    if any(not segment for segment in segments) or not name:
        raise RepositoryUrlMismatch("REPOSITORY_URL_MISMATCH")
    path = parsed.path.rstrip("/")
    if path.casefold().endswith(".git"):
        path = path[:-4]
    if path.casefold() != f"/{owner.strip('/')}/{name}".casefold():
        raise RepositoryUrlMismatch("REPOSITORY_URL_MISMATCH")


class GitHubProvider:
    def __init__(self, base_url: str, token: str | None, transport: ProviderTransport) -> None:
        transport.policy.validate_url(base_url)
        if token is None and base_url.rstrip("/") != "https://api.github.com":
            raise ValueError("Anonymous GitHub access supports github.com only")
        self.base_url = base_url.rstrip("/")
        self.token = token
        self.transport = transport

    def _headers(self) -> dict[str, str]:
        headers = {
            "Accept": "application/vnd.github+json",
            "X-GitHub-Api-Version": "2022-11-28",
        }
        if self.token is not None:
            headers["Authorization"] = f"Bearer {self.token}"
        return headers

    async def verify_public_repository(self, owner: str, name: str) -> None:
        if self.token is not None:
            raise ValueError("Public repository verification requires anonymous access")
        url = f"{self.base_url}/repos/{_path_component(owner)}/{_path_component(name)}"
        try:
            response = await self.transport.request("GET", url, self._headers())
        except ProviderRequestError as error:
            if str(error) == "PROVIDER_NOT_FOUND":
                raise ProviderRequestError("PUBLIC_REPOSITORY_UNAVAILABLE") from None
            raise
        if not isinstance(response, dict) or not isinstance(response.get("private"), bool):
            raise ProviderRequestError("PROVIDER_RESPONSE_INVALID")
        if response["private"]:
            raise ProviderRequestError("PUBLIC_REPOSITORY_UNAVAILABLE")

    def _hook_url(self, owner: str, name: str, hook_id: str | None = None) -> str:
        if self.token is None:
            raise ProviderRequestError("PROVIDER_OPERATION_UNSUPPORTED")
        url = f"{self.base_url}/repos/{_path_component(owner)}/{_path_component(name)}/hooks"
        return f"{url}/{_path_component(hook_id)}" if hook_id else url

    async def resolve_branch_commit(self, owner: str, name: str, branch: str) -> str:
        if not branch or len(branch) > 255:
            raise ProviderRequestError("BRANCH_NOT_ALLOWED")
        url = f"{self.base_url}/repos/{_path_component(owner)}/{_path_component(name)}/git/ref/heads/{quote(branch, safe='')}"
        try:
            response = await self.transport.request("GET", url, self._headers())
        except ProviderRequestError as error:
            if self.token is None and str(error) == "PROVIDER_NOT_FOUND":
                raise ProviderRequestError("PUBLIC_BRANCH_NOT_FOUND") from None
            raise
        if not isinstance(response, dict) or response.get("ref") != f"refs/heads/{branch}":
            raise ProviderRequestError("PROVIDER_RESPONSE_INVALID")
        reference = response.get("object")
        if not isinstance(reference, dict) or reference.get("type") != "commit":
            raise ProviderRequestError("PROVIDER_RESPONSE_INVALID")
        sha = reference.get("sha")
        if not isinstance(sha, str) or not re.fullmatch(r"[a-fA-F0-9]{40}(?:[a-fA-F0-9]{24})?", sha):
            raise ProviderRequestError("PROVIDER_RESPONSE_INVALID")
        return sha.lower()

    async def create_hook(self, owner: str, name: str, callback: str, secret: str) -> str:
        validate_callback(callback)
        response = await self.transport.request("POST", self._hook_url(owner, name), self._headers(), {
            "name": "web", "active": False, "events": ["push"],
            "config": {"url": callback, "content_type": "json", "secret": secret, "insecure_ssl": "0"},
        })
        return _remote_id(response)

    async def get_hook(self, owner: str, name: str, hook_id: str) -> dict:
        response = await self.transport.request("GET", self._hook_url(owner, name, hook_id), self._headers())
        config = response.get("config")
        return {
            "id": _remote_id(response), "active": bool(response.get("active")),
            "url": config.get("url") if isinstance(config, dict) else None,
        }

    async def list_hooks(self, owner: str, name: str) -> list[dict]:
        response = await self.transport.request("GET", self._hook_url(owner, name), self._headers(), params={"per_page": 100})
        if not isinstance(response, list):
            raise ProviderRequestError("PROVIDER_RESPONSE_INVALID")
        if len(response) >= 100:
            raise ProviderRequestError("PROVIDER_LIST_INCOMPLETE")
        return [{"id": _remote_id(item), "url": item.get("config", {}).get("url")}
                for item in response if isinstance(item, dict)]

    async def update_hook(self, owner: str, name: str, hook_id: str, callback: str, secret: str, enabled: bool) -> None:
        validate_callback(callback)
        await self.transport.request("PATCH", self._hook_url(owner, name, hook_id), self._headers(), {
            "active": enabled, "events": ["push"],
            "config": {"url": callback, "content_type": "json", "secret": secret, "insecure_ssl": "0"},
        })

    async def delete_hook(self, owner: str, name: str, hook_id: str) -> None:
        await self.transport.request("DELETE", self._hook_url(owner, name, hook_id), self._headers())

    async def test_hook(self, owner: str, name: str, hook_id: str) -> None:
        await self.transport.request("POST", self._hook_url(owner, name, hook_id) + "/pings", self._headers())


class GitLabProvider:
    def __init__(self, base_url: str, token: str, transport: ProviderTransport) -> None:
        transport.policy.validate_url(base_url)
        self.base_url = base_url.rstrip("/")
        self.token = token
        self.transport = transport

    def _headers(self) -> dict[str, str]:
        return {"PRIVATE-TOKEN": self.token}

    def _hook_url(self, project_id: str, hook_id: str | None = None) -> str:
        project_path = "/".join(_path_component(part) for part in project_id.split("/"))
        url = f"{self.base_url}/projects/{quote(project_path, safe='')}/hooks"
        return f"{url}/{_path_component(hook_id)}" if hook_id else url

    async def resolve_branch_commit(self, project_id: str, branch: str) -> str:
        if not branch or len(branch) > 255:
            raise ProviderRequestError("BRANCH_NOT_ALLOWED")
        project_path = "/".join(_path_component(part) for part in project_id.split("/"))
        url = f"{self.base_url}/projects/{quote(project_path, safe='')}/repository/branches/{quote(branch, safe='')}"
        response = await self.transport.request("GET", url, self._headers())
        commit = response.get("commit") if isinstance(response, dict) else None
        sha = commit.get("id") if isinstance(commit, dict) else None
        if not isinstance(sha, str) or not re.fullmatch(r"[a-fA-F0-9]{40}(?:[a-fA-F0-9]{24})?", sha):
            raise ProviderRequestError("PROVIDER_RESPONSE_INVALID")
        return sha.lower()

    async def create_hook(self, project_id: str, callback: str, secret: str) -> str:
        validate_callback(callback)
        response = await self.transport.request("POST", self._hook_url(project_id), self._headers(), {
            "url": callback, "token": secret, "push_events": False, "enable_ssl_verification": True,
        })
        return _remote_id(response)

    async def get_hook(self, project_id: str, hook_id: str) -> dict:
        response = await self.transport.request("GET", self._hook_url(project_id, hook_id), self._headers())
        return {
            "id": _remote_id(response),
            "active": bool(response.get("push_events")) and not bool(response.get("disabled_until")),
            "url": response.get("url"),
        }

    async def list_hooks(self, project_id: str) -> list[dict]:
        response = await self.transport.request("GET", self._hook_url(project_id), self._headers(), params={"per_page": 100})
        if not isinstance(response, list):
            raise ProviderRequestError("PROVIDER_RESPONSE_INVALID")
        if len(response) >= 100:
            raise ProviderRequestError("PROVIDER_LIST_INCOMPLETE")
        return [{"id": _remote_id(item), "url": item.get("url")}
                for item in response if isinstance(item, dict)]

    async def update_hook(self, project_id: str, hook_id: str, callback: str, secret: str, enabled: bool) -> None:
        validate_callback(callback)
        await self.transport.request("PUT", self._hook_url(project_id, hook_id), self._headers(), {
            "url": callback, "token": secret, "push_events": enabled, "enable_ssl_verification": True,
        })

    async def delete_hook(self, project_id: str, hook_id: str) -> None:
        await self.transport.request("DELETE", self._hook_url(project_id, hook_id), self._headers())

    async def test_hook(self, project_id: str, hook_id: str) -> None:
        await self.transport.request("POST", self._hook_url(project_id, hook_id) + "/test/push_events", self._headers())