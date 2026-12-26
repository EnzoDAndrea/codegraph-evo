# Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
from __future__ import annotations

from enum import Enum
from typing import Annotated, Literal
from datetime import datetime
from uuid import UUID
from urllib.parse import urlsplit

from pydantic import BaseModel, ConfigDict, Field, SecretStr, StrictBool, field_validator, model_validator


def to_camel(value: str) -> str:
    head, *tail = value.split("_")
    return head + "".join(part[:1].upper() + part[1:] for part in tail)


class ApiModel(BaseModel):
    model_config = ConfigDict(
        alias_generator=to_camel,
        populate_by_name=True,
        extra="forbid",
    )


class IndexProgress(ApiModel):
    engine_instance_id: UUID
    sequence: int = Field(ge=0, le=2**63-1, strict=True)
    sampled_at: datetime
    collected_at: datetime
    last_advanced_at: datetime | None
    generation: int | None = Field(default=None, ge=1, le=2**63-1, strict=True)
    model: Literal["graph-only", "bge-small", "jina-code-v2", "granite-97m", "embeddings_small"]
    # `preparation` and `publication` are the builder's, `linking` the engine's
    phase: Literal["preparation", "waiting", "parsing", "linking", "embedding", "pruning", "persistence", "publication", "idle"]
    phase_state: Literal["running", "completed", "not_required"]
    unit: Literal["files", "symbols", "batches"] | None
    processed: int | None = Field(ge=0, le=2**63-1, strict=True)
    total: int | None = Field(ge=0, le=2**63-1, strict=True)
    succeeded: int | None = Field(ge=0, le=2**63-1, strict=True)
    skipped: int | None = Field(ge=0, le=2**63-1, strict=True)
    failed: int | None = Field(ge=0, le=2**63-1, strict=True)
    total_revision: int = Field(ge=0, le=2**63-1, strict=True)
    total_changed: bool
    counter_state: Literal["known", "unknown_total", "empty", "not_required", "inconsistent"]
    percent: float | None = Field(ge=0, le=100, allow_inf_nan=False)


class IndexObservationResponse(ApiModel):
    job_id: UUID
    operation_id: UUID
    attempt: int
    observed_at: datetime
    state: Literal["fresh", "stale", "unavailable"]
    reason_code: Literal["INDEX_OBSERVATION_MISSING", "INDEX_OBSERVATION_STALE", "INDEX_OBSERVATION_INVALID",
                         "INDEX_OBSERVATION_UNCORRELATED", "INDEX_OBSERVATION_COLLECTOR_UNAVAILABLE"] | None
    progress: IndexProgress | None
    refresh_interval_seconds: int
    stale_after_seconds: int


class EngineResourceSample(ApiModel):
    engine_instance_id: UUID
    sequence: int = Field(ge=0, le=2**63-1, strict=True)
    sampled_at: datetime
    collected_at: datetime
    source: Literal["cgroup_v1", "cgroup_v2"]
    scope: Literal["engine_container"]
    window_seconds: float | None = Field(ge=0, allow_inf_nan=False)
    cpu_cores: float | None = Field(ge=0, allow_inf_nan=False)
    cpu_limit_cores: float | None = Field(gt=0, allow_inf_nan=False)
    cpu_percent: float | None = Field(ge=0, allow_inf_nan=False)
    cpu_limit_state: Literal["finite", "unlimited", "unavailable"]
    cpu_limit_visibility: Literal["complete", "partial", "unavailable"]
    memory_bytes: int | None = Field(ge=0, le=2**63-1, strict=True)
    memory_limit_bytes: int | None = Field(gt=0, le=2**63-1, strict=True)
    memory_percent: float | None = Field(ge=0, allow_inf_nan=False)
    memory_limit_state: Literal["finite", "unlimited", "unavailable"]
    memory_limit_visibility: Literal["complete", "partial", "unavailable"]
    memory_includes_cache: Literal[True]
    # the highest sample of the last operation of a builder; derived here, never read from the file
    peak_memory_bytes: int | None = Field(default=None, ge=0, le=2**63-1, strict=True)
    peak_operation_id: UUID | None = None


class ResourceThresholds(ApiModel):
    warning_percent: float
    critical_percent: float


class EngineResourcesResponse(ApiModel):
    observed_at: datetime
    state: Literal["fresh", "stale", "unavailable"]
    reason_code: Literal["RESOURCE_SAMPLE_MISSING", "RESOURCE_SAMPLE_STALE", "RESOURCE_SAMPLE_INVALID",
                         "RESOURCE_SAMPLE_COLLECTOR_UNAVAILABLE"] | None
    sample: EngineResourceSample | None
    thresholds: ResourceThresholds
    refresh_interval_seconds: int
    stale_after_seconds: int


class Provider(str, Enum):
    GITLAB = "gitlab"
    GITHUB = "github"
    GITHUB_PUBLIC = "github_public"
    GITHUB_ENTERPRISE = "github_enterprise"


class IndexJobCreateRequest(ApiModel):
    mode: Literal["incremental", "rebuild"]
    scope: Literal["global"]
    # recompute every embedding instead of reusing the verified cache; rebuild only
    recompute_embeddings: StrictBool = False

    @model_validator(mode="after")
    def _recompute_needs_rebuild(self):
        if self.recompute_embeddings and self.mode != "rebuild":
            raise ValueError("recomputeEmbeddings requires mode rebuild")
        return self


class IndexOperationSnapshot(ApiModel):
    repository_id: UUID
    job_id: UUID
    publish_generation: Annotated[int, Field(strict=True, ge=1)]
    commit_sha: Annotated[str, Field(pattern=r"^[0-9a-f]{40}([0-9a-f]{24})?$")] | None
    tree_digest: Annotated[str, Field(pattern=r"^[0-9a-f]{64}$")]


class IndexOperationAck(ApiModel):
    operation_id: UUID
    attempt: Annotated[int, Field(strict=True, ge=1, le=3)]
    scope: Literal["global"]
    generation: Annotated[int, Field(strict=True, ge=1)]
    model: Literal["graph-only", "bge-small", "jina-code-v2", "granite-97m", "embeddings_small"]
    graph: Literal["complete", "failed"]
    embedding: Literal["complete", "not_required", "failed"]
    persistence: Literal["complete", "failed"]
    snapshots: list[IndexOperationSnapshot]


class RepositoryOperationAck(IndexOperationAck):
    schema_version: Literal[2]
    scope: Literal["repository"]
    repository_id: UUID
    fencing_epoch: Annotated[int, Field(strict=True, ge=1)]
    target_revision: Annotated[int, Field(strict=True, ge=1)]
    served_generation: UUID


class IndexJobResponse(ApiModel):
    id: UUID
    operation_id: UUID
    mode: Literal["incremental", "rebuild"]
    recompute_embeddings: bool = False
    scope: Literal["global", "repository"]
    repository_id: UUID | None = None
    origin: Literal["manual", "automatic"]
    target_revision: Annotated[int, Field(strict=True, ge=1)] | None
    superseded_by_revision: Annotated[int, Field(strict=True, ge=1)] | None
    status: Literal["QUEUED", "RUNNING", "RECONCILING", "SUCCESS", "FAILED", "UNVERIFIABLE", "SUPERSEDED"]
    attempt: Annotated[int, Field(strict=True, ge=0)]
    queued_at: datetime
    started_at: datetime | None
    completed_at: datetime | None
    error_code: str | None
    ack: RepositoryOperationAck | IndexOperationAck | None


class RepositoryIndexJobCreateRequest(ApiModel):
    mode: Literal["incremental", "rebuild"]
    # (see IndexJobCreateRequest)
    recompute_embeddings: StrictBool = False

    @model_validator(mode="after")
    def _recompute_needs_rebuild(self):
        if self.recompute_embeddings and self.mode != "rebuild":
            raise ValueError("recomputeEmbeddings requires mode rebuild")
        return self


class RepositoryResourceRole(ApiModel):
    state: Literal["fresh", "stale", "unavailable"]
    sample: EngineResourceSample | None


class RepositoryBuilderRole(RepositoryResourceRole):
    # `off` is the normal state of a builder that is a Job
    lifecycle: Literal["off", "starting", "running", "always_on"] = "always_on"


class RepositoryResourceRoles(ApiModel):
    reader: RepositoryResourceRole
    builder: RepositoryBuilderRole


class RepositoryResourcesResponse(ApiModel):
    repository_id: UUID
    observed_at: datetime
    roles: RepositoryResourceRoles
    thresholds: ResourceThresholds
    refresh_interval_seconds: int
    stale_after_seconds: int


class IndexJobPageResponse(ApiModel):
    items: list[IndexJobResponse]
    next_cursor: str | None


class IndexLogEntryResponse(ApiModel):
    sequence: int
    timestamp: datetime
    attempt: int
    phase: str
    event: str
    code: str
    counts: dict[str, int]


class IndexLogPageResponse(ApiModel):
    items: list[IndexLogEntryResponse]
    next_cursor: str | None


class AdminBootstrapRequest(ApiModel):
    username: Annotated[str, Field(min_length=3, max_length=128)]
    password: Annotated[SecretStr, Field(min_length=12, max_length=128)]


class AdminLoginRequest(ApiModel):
    username: Annotated[str, Field(min_length=1, max_length=128)]
    password: Annotated[SecretStr, Field(min_length=1, max_length=128)]


class AdminSessionResponse(ApiModel):
    user_id: str
    username: str
    role: str
    expires_at: str


class CsrfResponse(ApiModel):
    csrf_token: str


class RepositoryCreateRequest(ApiModel):
    project_name: Annotated[str, Field(pattern=r"^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$")]
    display_name: Annotated[str, Field(min_length=1, max_length=200)]
    provider: Provider
    repository_url: Annotated[str, Field(min_length=1, max_length=2048)]
    owner: Annotated[str, Field(min_length=1, max_length=200)]
    name: Annotated[str, Field(min_length=1, max_length=200)]
    target_branch: Annotated[str, Field(min_length=1, max_length=255)]
    enabled: bool = True
    automatic_update_enabled: bool = True

    @model_validator(mode="after")
    def validate_public_repository(self):
        if self.provider == Provider.GITHUB_PUBLIC:
            from .provider_api import validate_public_repository_url
            validate_public_repository_url(self.repository_url, self.owner, self.name)
            if "automatic_update_enabled" in self.model_fields_set and self.automatic_update_enabled:
                raise ValueError("GitHub public supports manual sync only")
            self.automatic_update_enabled = False
        return self

    @field_validator("repository_url")
    @classmethod
    def validate_repository_url(cls, value: str) -> str:
        parsed = urlsplit(value)
        if parsed.scheme != "https" or not parsed.hostname or parsed.username or parsed.password:
            raise ValueError("Repository URL must be HTTPS and must not contain userinfo")
        if parsed.query or parsed.fragment:
            raise ValueError("Repository URL must not include query or fragment")
        return value.rstrip("/")


class RepositoryPatchRequest(ApiModel):
    display_name: Annotated[str, Field(min_length=1, max_length=200)] | None = None
    target_branch: Annotated[str, Field(min_length=1, max_length=255)] | None = None
    enabled: bool | None = None
    automatic_update_enabled: bool | None = None


class CredentialType(str, Enum):
    GITLAB_PAT = "GITLAB_PAT"
    GITLAB_PROJECT_ACCESS_TOKEN = "GITLAB_PROJECT_ACCESS_TOKEN"
    GITHUB_PAT = "GITHUB_PAT"


class CredentialWriteRequest(ApiModel):
    credential_type: CredentialType
    secret: Annotated[SecretStr, Field(min_length=1, max_length=8192)]


class CredentialStatusResponse(ApiModel):
    credential_configured: bool
    credential_type: str | None = None
    masked_value: str | None = None
    last_updated_at: str | None = None


class RepositoryResponse(ApiModel):
    id: str
    project_name: str
    display_name: str
    provider: str
    repository_url: str | None
    owner: str | None
    name: str | None
    target_branch: str | None
    workspace_directory: str
    enabled: bool
    automatic_update_enabled: bool
    status: str
    deployed_commit_sha: str | None = None
    previous_deployed_commit_sha: str | None = None
    latest_webhook_commit_sha: str | None = None
    credential: CredentialStatusResponse
    last_synchronized_at: str | None = None
    created_at: str
    updated_at: str


class RepositoryPageResponse(ApiModel):
    items: list[RepositoryResponse]
    next_cursor: str | None = None


class WebhookCreateRequest(ApiModel):
    repository_id: str
    provider: Provider
    enabled: bool = True


class WebhookPatchRequest(ApiModel):
    enabled: bool


class WebhookResponse(ApiModel):
    id: str
    repository_id: str
    provider: str
    enabled: bool
    registration_status: str
    endpoint_url: str
    remote_webhook_id: str | None
    secret_configured: bool
    last_registered_at: str | None


class WebhookPageResponse(ApiModel):
    items: list[WebhookResponse]
    next_cursor: str | None = None


class EventResponse(ApiModel):
    id: str
    provider: str
    repository_id: str | None
    branch: str | None
    commit_sha: str | None
    event_type: str
    validation_status: str
    disposition: str
    correlation_id: str
    received_at: str


class EventPageResponse(ApiModel):
    items: list[EventResponse]
    next_cursor: str | None = None


class JobResponse(ApiModel):
    id: str
    repository_id: str | None
    webhook_event_id: str | None
    source: str
    branch: str | None
    requested_commit_sha: str | None
    previous_commit_sha: str | None
    deployed_commit_sha: str | None
    status: str
    attempt: int
    max_attempts: int
    queued_at: str
    started_at: str | None
    completed_at: str | None
    duration_seconds: float | None
    error_code: str | None
    error_message: str | None
    worker: str | None
    correlation_id: str
    # derived on read from index jobs; `status` stays the persisted state.
    indexing: dict | None = None
    display_status: str | None = None


class JobPageResponse(ApiModel):
    items: list[JobResponse]
    next_cursor: str | None = None


class JobLogEntryResponse(ApiModel):
    timestamp: str
    level: str
    event: str
    state: str
    error_code: str | None
    correlation_id: str
    details: dict


class JobLogPageResponse(ApiModel):
    items: list[JobLogEntryResponse]
    next_cursor: str | None = None


class VersionResponse(ApiModel):
    id: str
    source: str
    commit_sha: str | None
    archive_digest: str | None
    previous_version_id: str | None
    job_id: str
    published_at: str


class VersionPageResponse(ApiModel):
    items: list[VersionResponse]
    next_cursor: str | None = None


class RuntimeSettingsResponse(ApiModel):
    # Upload limits (manual archive upload and extraction, manager API).
    max_upload_size_mb: int
    max_extracted_size_mb: int
    max_extracted_files: int
    # workspace limits enforced by the publisher on every published workspace (sync and upload).
    workspace_max_size_mb: int
    workspace_max_files: int
    retry_delays_seconds: list[int]
    max_attempts: int
    webhook_rate_limit_per_minute: int


class ServiceStatusResponse(ApiModel):
    checked_at: str
    database: str
    codegraph: str
    worker: str


class OperationsSummaryResponse(ApiModel):
    repository_count: int
    synced_repository_count: int
    active_job_count: int
    failed_job_count: int
    recent_events: list[EventResponse]
    recent_jobs: list[JobResponse]
    services: ServiceStatusResponse

class RollbackRequest(ApiModel):
    version_id: str = Field(min_length=1, max_length=36)
