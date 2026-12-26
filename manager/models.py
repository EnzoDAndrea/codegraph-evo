# Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
from __future__ import annotations

import uuid
from datetime import datetime, timezone

from sqlalchemy import (
    JSON,
    Boolean,
    BigInteger,
    CheckConstraint,
    DateTime,
    Float,
    ForeignKey,
    ForeignKeyConstraint,
    Index,
    Integer,
    LargeBinary,
    String,
    Text,
    TypeDecorator,
    UniqueConstraint,
    text,
)
from sqlalchemy.types import UserDefinedType
from sqlalchemy.orm import DeclarativeBase, Mapped, mapped_column, relationship
from sqlalchemy.dialects.postgresql import JSONB


def new_id() -> str:
    return str(uuid.uuid4())


def utc_now() -> datetime:
    return datetime.now(timezone.utc)


class Base(DeclarativeBase):
    pass


class AdminUser(Base):
    __tablename__ = "admin_users"
    __table_args__ = (UniqueConstraint("role", name="uq_admin_role_v1"),)

    id: Mapped[str] = mapped_column(String(36), primary_key=True, default=new_id)
    username: Mapped[str] = mapped_column(String(128), unique=True, nullable=False)
    password_hash: Mapped[str] = mapped_column(String(512), nullable=False)
    role: Mapped[str] = mapped_column(String(32), nullable=False, default="ADMIN")
    enabled: Mapped[bool] = mapped_column(Boolean, nullable=False, default=True)
    created_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), default=utc_now, nullable=False)
    last_login_at: Mapped[datetime | None] = mapped_column(DateTime(timezone=True))

    sessions: Mapped[list[AdminSession]] = relationship(back_populates="admin", cascade="all, delete-orphan")


class AdminSession(Base):
    __tablename__ = "admin_sessions"

    id: Mapped[str] = mapped_column(String(36), primary_key=True, default=new_id)
    admin_user_id: Mapped[str] = mapped_column(ForeignKey("admin_users.id", ondelete="CASCADE"), nullable=False)
    token_digest: Mapped[str] = mapped_column(String(64), unique=True, nullable=False)
    csrf_digest: Mapped[str] = mapped_column(String(64), nullable=False)
    created_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), default=utc_now, nullable=False)
    expires_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)
    last_used_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), default=utc_now, nullable=False)
    revoked_at: Mapped[datetime | None] = mapped_column(DateTime(timezone=True))

    admin: Mapped[AdminUser] = relationship(back_populates="sessions")


class AdminIdempotencyRequest(Base):
    __tablename__ = "admin_idempotency_requests"
    __table_args__ = (Index("ix_admin_idempotency_expiry", "expires_at"),)

    idempotency_hash: Mapped[str] = mapped_column(String(64), primary_key=True)
    request_fingerprint: Mapped[str] = mapped_column(String(64), nullable=False)
    resource_id: Mapped[str] = mapped_column(String(36), nullable=False)
    created_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), default=utc_now, nullable=False)
    expires_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)


class Repository(Base):
    __tablename__ = "repositories"
    __table_args__ = (
        UniqueConstraint("provider", "remote_repository_id", name="uq_repository_provider_remote_id"),
        Index("ix_repositories_created_id", "created_at", "id"),
        Index("uq_repositories_active_project_name", "project_name", unique=True,
              postgresql_where=text("deleted_at IS NULL"), sqlite_where=text("deleted_at IS NULL")),
    )

    id: Mapped[str] = mapped_column(String(36), primary_key=True, default=new_id)
    project_name: Mapped[str] = mapped_column(String(128), nullable=False)
    display_name: Mapped[str] = mapped_column(String(200), nullable=False)
    provider: Mapped[str] = mapped_column(String(32), nullable=False)
    repository_url: Mapped[str | None] = mapped_column(Text)
    remote_repository_id: Mapped[str | None] = mapped_column(String(255))
    owner: Mapped[str | None] = mapped_column(String(200))
    name: Mapped[str | None] = mapped_column(String(200))
    target_branch: Mapped[str | None] = mapped_column(String(255))
    enabled: Mapped[bool] = mapped_column(Boolean, nullable=False, default=True)
    automatic_update_enabled: Mapped[bool] = mapped_column(Boolean, nullable=False, default=True)
    status: Mapped[str] = mapped_column(String(32), nullable=False, default="NOT_SYNCED")
    current_commit_sha: Mapped[str | None] = mapped_column(String(64))
    previous_commit_sha: Mapped[str | None] = mapped_column(String(64))
    last_received_commit_sha: Mapped[str | None] = mapped_column(String(64))
    last_synchronized_at: Mapped[datetime | None] = mapped_column(DateTime(timezone=True))
    created_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), default=utc_now, nullable=False)
    updated_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), default=utc_now, onupdate=utc_now, nullable=False)
    deleted_at: Mapped[datetime | None] = mapped_column(DateTime(timezone=True))
    # global mode only; set by the git-worker once the deleted repository's workspace is gone.
    workspace_released_at: Mapped[datetime | None] = mapped_column(DateTime(timezone=True))

    credentials: Mapped[list[ProviderCredential]] = relationship(back_populates="repository", cascade="all, delete-orphan")


class ProviderCredential(Base):
    __tablename__ = "provider_credentials"
    __table_args__ = (
        Index(
            "uq_provider_credentials_active",
            "repository_id",
            "credential_type",
            unique=True,
            postgresql_where=text("is_active"),
            sqlite_where=text("is_active = 1"),
        ),
    )

    id: Mapped[str] = mapped_column(String(36), primary_key=True, default=new_id)
    repository_id: Mapped[str] = mapped_column(ForeignKey("repositories.id", ondelete="CASCADE"), nullable=False)
    provider: Mapped[str] = mapped_column(String(32), nullable=False)
    credential_type: Mapped[str] = mapped_column(String(64), nullable=False)
    encrypted_value: Mapped[bytes] = mapped_column(LargeBinary, nullable=False)
    nonce: Mapped[bytes] = mapped_column(LargeBinary(12), nullable=False)
    encrypted_dek: Mapped[bytes] = mapped_column(LargeBinary, nullable=False)
    dek_nonce: Mapped[bytes] = mapped_column(LargeBinary(12), nullable=False)
    algorithm: Mapped[str] = mapped_column(String(32), nullable=False, default="AES-256-GCM")
    wrapping_algorithm: Mapped[str] = mapped_column(String(32), nullable=False, default="AES-256-GCM")
    key_version: Mapped[str] = mapped_column(String(64), nullable=False)
    schema_version: Mapped[int] = mapped_column(nullable=False, default=1)
    masked_value: Mapped[str] = mapped_column(String(64), nullable=False)
    is_active: Mapped[bool] = mapped_column(Boolean, nullable=False, default=True)
    created_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), default=utc_now, nullable=False)
    rotated_at: Mapped[datetime | None] = mapped_column(DateTime(timezone=True))

    repository: Mapped[Repository] = relationship(back_populates="credentials")


class EncryptionKeyCheck(Base):
    __tablename__ = "encryption_key_checks"

    key_version: Mapped[str] = mapped_column(String(64), primary_key=True)
    nonce: Mapped[bytes] = mapped_column(LargeBinary(12), nullable=False)
    ciphertext: Mapped[bytes] = mapped_column(LargeBinary, nullable=False)
    created_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), default=utc_now, nullable=False)


class Webhook(Base):
    __tablename__ = "webhooks"
    __table_args__ = (UniqueConstraint("provider", "remote_hook_id", name="uq_webhook_provider_remote"),)

    id: Mapped[str] = mapped_column(String(36), primary_key=True, default=new_id)
    repository_id: Mapped[str] = mapped_column(ForeignKey("repositories.id", ondelete="CASCADE"), unique=True, nullable=False)
    provider: Mapped[str] = mapped_column(String(32), nullable=False)
    endpoint_url: Mapped[str] = mapped_column(Text, nullable=False)
    remote_hook_id: Mapped[str | None] = mapped_column(String(255))
    registration_status: Mapped[str] = mapped_column(String(32), nullable=False, default="NOT_REGISTERED")
    pending_operation: Mapped[str | None] = mapped_column(String(16))
    enabled: Mapped[bool] = mapped_column(Boolean, nullable=False, default=True)
    secret_credential_id: Mapped[str] = mapped_column(String(36), nullable=False)
    encrypted_secret: Mapped[bytes] = mapped_column(LargeBinary, nullable=False)
    nonce: Mapped[bytes] = mapped_column(LargeBinary(12), nullable=False)
    encrypted_dek: Mapped[bytes] = mapped_column(LargeBinary, nullable=False)
    dek_nonce: Mapped[bytes] = mapped_column(LargeBinary(12), nullable=False)
    key_version: Mapped[str] = mapped_column(String(64), nullable=False)
    created_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), default=utc_now, nullable=False)
    updated_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), default=utc_now, onupdate=utc_now, nullable=False)
    last_registered_at: Mapped[datetime | None] = mapped_column(DateTime(timezone=True))


class WebhookEvent(Base):
    __tablename__ = "webhook_events"
    __table_args__ = (
        Index("ix_webhook_events_repository_received", "repository_id", "received_at", "id"),
        Index("ix_webhook_events_expiry", "expires_at"),
    )

    id: Mapped[str] = mapped_column(String(36), primary_key=True, default=new_id)
    webhook_id: Mapped[str | None] = mapped_column(ForeignKey("webhooks.id", ondelete="SET NULL"))
    repository_id: Mapped[str | None] = mapped_column(ForeignKey("repositories.id", ondelete="SET NULL"))
    provider: Mapped[str] = mapped_column(String(32), nullable=False)
    remote_repository_id: Mapped[str | None] = mapped_column(String(255))
    delivery_id: Mapped[str | None] = mapped_column(String(255))
    event_type: Mapped[str] = mapped_column(String(128), nullable=False)
    ref: Mapped[str | None] = mapped_column(String(512))
    branch: Mapped[str | None] = mapped_column(String(255))
    commit_sha: Mapped[str | None] = mapped_column(String(64))
    payload_digest: Mapped[str] = mapped_column(String(64), nullable=False)
    validation_status: Mapped[str] = mapped_column(String(32), nullable=False)
    disposition: Mapped[str] = mapped_column(String(32), nullable=False)
    reason_code: Mapped[str | None] = mapped_column(String(64))
    correlation_id: Mapped[str] = mapped_column(String(128), nullable=False)
    received_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), default=utc_now, nullable=False)
    expires_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)


class WebhookDedupeKey(Base):
    __tablename__ = "webhook_dedupe_keys"

    idempotency_key: Mapped[str] = mapped_column(String(64), primary_key=True)
    payload_digest: Mapped[str] = mapped_column(String(64), nullable=False)
    event_id: Mapped[str] = mapped_column(String(36), nullable=False)
    job_id: Mapped[str | None] = mapped_column(String(36))
    created_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), default=utc_now, nullable=False)
    expires_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)


class UpdateJob(Base):
    __tablename__ = "update_jobs"
    __table_args__ = (
        Index("ix_update_jobs_fifo", "repository_id", "status", "available_at", "queued_at", "id"),
        Index(
            "uq_update_jobs_active_lease",
            "repository_id",
            unique=True,
            postgresql_where=text("lease_expires_at IS NOT NULL"),
            sqlite_where=text("lease_expires_at IS NOT NULL"),
        ),
        Index("ix_update_jobs_expiry", "expires_at"),
    )

    id: Mapped[str] = mapped_column(String(36), primary_key=True, default=new_id)
    repository_id: Mapped[str | None] = mapped_column(ForeignKey("repositories.id", ondelete="SET NULL"))
    webhook_event_id: Mapped[str | None] = mapped_column(
        ForeignKey("webhook_events.id", ondelete="SET NULL"), unique=True,
    )
    retry_of_job_id: Mapped[str | None] = mapped_column(ForeignKey("update_jobs.id", ondelete="SET NULL"))
    source: Mapped[str] = mapped_column(String(32), nullable=False)
    branch: Mapped[str | None] = mapped_column(String(255))
    requested_commit_sha: Mapped[str | None] = mapped_column(String(64))
    previous_commit_sha: Mapped[str | None] = mapped_column(String(64))
    deployed_commit_sha: Mapped[str | None] = mapped_column(String(64))
    upload_digest: Mapped[str | None] = mapped_column(String(64))
    status: Mapped[str] = mapped_column(String(32), nullable=False)
    attempt: Mapped[int] = mapped_column(Integer, nullable=False, default=0)
    max_attempts: Mapped[int] = mapped_column(Integer, nullable=False, default=4)
    available_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)
    lease_owner: Mapped[str | None] = mapped_column(String(128))
    lease_token_hash: Mapped[str | None] = mapped_column(String(64))
    lease_expires_at: Mapped[datetime | None] = mapped_column(DateTime(timezone=True))
    heartbeat_at: Mapped[datetime | None] = mapped_column(DateTime(timezone=True))
    worker_id: Mapped[str | None] = mapped_column(String(128))
    correlation_id: Mapped[str] = mapped_column(String(128), nullable=False)
    queued_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), default=utc_now, nullable=False)
    created_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), default=utc_now, nullable=False)
    updated_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), default=utc_now, onupdate=utc_now, nullable=False)
    started_at: Mapped[datetime | None] = mapped_column(DateTime(timezone=True))
    completed_at: Mapped[datetime | None] = mapped_column(DateTime(timezone=True))
    duration_seconds: Mapped[float | None] = mapped_column(Float)
    error_code: Mapped[str | None] = mapped_column(String(64))
    error_message: Mapped[str | None] = mapped_column(Text)
    expires_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)


PUBLISH_REPOSITORY_FK = f"{Repository.__tablename__}.id"
PUBLISH_JOB_FK = f"{UpdateJob.__tablename__}.id"
PROJECT_VERSION_FK = "project_versions.id"


class IndexJob(Base):
    __tablename__ = "index_jobs"
    __table_args__ = (
        CheckConstraint("(scope = 'global' AND repository_id IS NULL) OR (scope = 'repository' AND repository_id IS NOT NULL)", name="ck_index_jobs_scope"),
        CheckConstraint("fencing_epoch IS NULL OR fencing_epoch > 0", name="ck_index_jobs_epoch"),
        CheckConstraint("mode IN ('incremental','rebuild')", name="ck_index_jobs_mode"),
        CheckConstraint("status IN ('QUEUED','RUNNING','RECONCILING','SUCCESS','FAILED','UNVERIFIABLE','SUPERSEDED')",
                        name="ck_index_jobs_status"),
        CheckConstraint("origin IN ('manual','automatic')", name="ck_index_jobs_origin"),
        CheckConstraint("target_revision IS NULL OR target_revision > 0", name="ck_index_jobs_target"),
        CheckConstraint("superseded_by_revision IS NULL OR superseded_by_revision > 0", name="ck_index_jobs_superseded"),
        Index("uq_index_jobs_automatic_pending", "scope", unique=True,
              postgresql_where=text("scope = 'global' AND origin = 'automatic' AND status = 'QUEUED'"),
              sqlite_where=text("scope = 'global' AND origin = 'automatic' AND status = 'QUEUED'")),
        Index("uq_repository_index_pending", "repository_id", unique=True,
              postgresql_where=text("scope = 'repository' AND origin = 'automatic' AND status = 'QUEUED'"),
              sqlite_where=text("scope = 'repository' AND origin = 'automatic' AND status = 'QUEUED'")),
        Index("uq_repository_index_active", "repository_id", unique=True,
              postgresql_where=text("scope = 'repository' AND status IN ('RUNNING','RECONCILING')"),
              sqlite_where=text("scope = 'repository' AND status IN ('RUNNING','RECONCILING')")),
        CheckConstraint("attempt >= 0 AND max_attempts BETWEEN 1 AND 3", name="ck_index_jobs_attempt"),
        CheckConstraint("expected_model IS NULL OR expected_model IN ('graph-only','bge-small','jina-code-v2','granite-97m','embeddings_small')",
                name="ck_index_jobs_model"),
        Index("uq_index_jobs_active", "scope", unique=True,
              postgresql_where=text("scope = 'global' AND status IN ('RUNNING','RECONCILING')"),
              sqlite_where=text("scope = 'global' AND status IN ('RUNNING','RECONCILING')")),
        Index("ix_index_jobs_fifo", "status", "available_at", "queued_at", "id"),
        Index("ix_index_jobs_expiry", "expires_at"),
    )

    id: Mapped[str] = mapped_column(String(36), primary_key=True, default=new_id)
    operation_id: Mapped[str] = mapped_column(String(36), unique=True, nullable=False, default=new_id)
    idempotency_hash: Mapped[str] = mapped_column(String(64), unique=True, nullable=False)
    request_fingerprint: Mapped[str] = mapped_column(String(64), nullable=False)
    mode: Mapped[str] = mapped_column(String(16), nullable=False)
    # explicit recompute of every embedding (manual rebuild only)
    recompute_embeddings: Mapped[bool] = mapped_column(Boolean, nullable=False, default=False, server_default=text("false"))
    scope: Mapped[str] = mapped_column(String(16), nullable=False, default="global")
    repository_id: Mapped[str | None] = mapped_column(ForeignKey("repositories.id", ondelete="RESTRICT"))
    fencing_epoch: Mapped[int | None] = mapped_column(BigInteger)
    origin: Mapped[str] = mapped_column(String(16), nullable=False, default="manual", server_default="manual")
    target_revision: Mapped[int | None] = mapped_column(BigInteger)
    superseded_by_revision: Mapped[int | None] = mapped_column(BigInteger)
    status: Mapped[str] = mapped_column(String(16), nullable=False, default="QUEUED")
    attempt: Mapped[int] = mapped_column(Integer, nullable=False, default=0)
    max_attempts: Mapped[int] = mapped_column(Integer, nullable=False, default=3)
    available_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False, default=utc_now)
    queued_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False, default=utc_now)
    started_at: Mapped[datetime | None] = mapped_column(DateTime(timezone=True))
    completed_at: Mapped[datetime | None] = mapped_column(DateTime(timezone=True))
    expires_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)
    lease_owner: Mapped[str | None] = mapped_column(String(128))
    lease_token_hash: Mapped[str | None] = mapped_column(String(64))
    lease_expires_at: Mapped[datetime | None] = mapped_column(DateTime(timezone=True))
    heartbeat_at: Mapped[datetime | None] = mapped_column(DateTime(timezone=True))
    sent_at: Mapped[datetime | None] = mapped_column(DateTime(timezone=True))
    expected_model: Mapped[str | None] = mapped_column(String(32))
    request_snapshots: Mapped[list | None] = mapped_column(JSON)
    error_code: Mapped[str | None] = mapped_column(String(64))
    ack: Mapped[dict | None] = mapped_column(JSON)
    last_engine_sequence: Mapped[int] = mapped_column(Integer, nullable=False, default=0)


class IndexLatestTarget(Base):
    __tablename__ = "index_latest_target"
    __table_args__ = (
        CheckConstraint("slot = 1", name="ck_index_latest_singleton"),
        CheckConstraint("revision > 0 AND retry_count >= 0", name="ck_index_latest_revision"),
    )
    slot: Mapped[int] = mapped_column(Integer, primary_key=True, default=1)
    revision: Mapped[int] = mapped_column(BigInteger, nullable=False, default=1)
    snapshots: Mapped[list] = mapped_column(JSON, nullable=False, default=list)
    fingerprint: Mapped[str] = mapped_column(String(64), nullable=False)
    expected_model: Mapped[str | None] = mapped_column(String(32))
    job_id: Mapped[str | None] = mapped_column(String(36))
    fulfilled_revision: Mapped[int | None] = mapped_column(BigInteger)
    full_required: Mapped[bool] = mapped_column(Boolean, nullable=False, default=True, server_default="true")
    baseline_model: Mapped[str | None] = mapped_column(String(32))
    retry_count: Mapped[int] = mapped_column(Integer, nullable=False, default=0)
    available_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False, default=utc_now)


class RepositoryRuntime(Base):
    __tablename__ = "repository_runtimes"
    __table_args__ = (CheckConstraint("state IN ('pending','shadow','active','tombstoned')", name="ck_repository_runtime_state"),
                     CheckConstraint("routing_epoch > 0", name="ck_repository_runtime_epoch"))
    repository_id: Mapped[str] = mapped_column(ForeignKey("repositories.id", ondelete="RESTRICT"), primary_key=True)
    endpoint_key: Mapped[str] = mapped_column(String(64), unique=True, nullable=False)
    state: Mapped[str] = mapped_column(String(16), nullable=False, default="pending")
    routing_epoch: Mapped[int] = mapped_column(BigInteger, nullable=False, default=1)
    updated_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False, default=utc_now)
    git_last_admitted_at: Mapped[datetime | None] = mapped_column(DateTime(timezone=True))


class RepositoryIndexTarget(Base):
    __tablename__ = "repository_index_targets"
    __table_args__ = (CheckConstraint("revision > 0 AND retry_count >= 0 AND fencing_epoch >= 0", name="ck_repository_target_counters"),)
    repository_id: Mapped[str] = mapped_column(ForeignKey("repositories.id", ondelete="RESTRICT"), primary_key=True)
    revision: Mapped[int] = mapped_column(BigInteger, nullable=False, default=1)
    snapshots: Mapped[list] = mapped_column(JSON, nullable=False, default=list)
    fingerprint: Mapped[str] = mapped_column(String(64), nullable=False)
    expected_model: Mapped[str | None] = mapped_column(String(32))
    job_id: Mapped[str | None] = mapped_column(String(36))
    fulfilled_revision: Mapped[int | None] = mapped_column(BigInteger)
    full_required: Mapped[bool] = mapped_column(Boolean, nullable=False, default=True, server_default="true")
    baseline_model: Mapped[str | None] = mapped_column(String(32))
    retry_count: Mapped[int] = mapped_column(Integer, nullable=False, default=0)
    available_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False, default=utc_now)
    fencing_epoch: Mapped[int] = mapped_column(BigInteger, nullable=False, default=0)
    last_admitted_at: Mapped[datetime | None] = mapped_column(DateTime(timezone=True))


class RuntimeAdmissionSlot(Base):
    __tablename__ = "runtime_admission_slots"
    __table_args__ = (CheckConstraint("kind IN ('builder','git','publisher') AND slot > 0 AND epoch >= 0", name="ck_runtime_admission_slot"),)
    kind: Mapped[str] = mapped_column(String(16), primary_key=True)
    slot: Mapped[int] = mapped_column(Integer, primary_key=True)
    repository_id: Mapped[str | None] = mapped_column(ForeignKey("repositories.id", ondelete="RESTRICT"))
    job_id: Mapped[str | None] = mapped_column(String(36))
    owner: Mapped[str | None] = mapped_column(String(128))
    token_hash: Mapped[str | None] = mapped_column(String(64))
    epoch: Mapped[int] = mapped_column(BigInteger, nullable=False, default=0)
    lease_expires_at: Mapped[datetime | None] = mapped_column(DateTime(timezone=True))
    heartbeat_at: Mapped[datetime | None] = mapped_column(DateTime(timezone=True))


class RepositoryResourceObservation(Base):
    __tablename__ = "repository_resource_observations"
    __table_args__ = (CheckConstraint("role IN ('reader','builder') AND sequence >= 0", name="ck_repository_resource_role"),)
    repository_id: Mapped[str] = mapped_column(ForeignKey("repositories.id", ondelete="RESTRICT"), primary_key=True)
    role: Mapped[str] = mapped_column(String(16), primary_key=True)
    engine_instance_id: Mapped[str] = mapped_column(String(36), nullable=False)
    sequence: Mapped[int] = mapped_column(BigInteger, nullable=False)
    sampled_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)
    collected_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)
    payload: Mapped[dict] = mapped_column(JSON().with_variant(JSONB(), "postgresql"), nullable=False)


class IndexJobLog(Base):
    __tablename__ = "index_job_logs"

    job_id: Mapped[str] = mapped_column(ForeignKey("index_jobs.id", ondelete="CASCADE"), primary_key=True)
    sequence: Mapped[int] = mapped_column(Integer, primary_key=True)
    timestamp: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False, default=utc_now)
    attempt: Mapped[int] = mapped_column(Integer, nullable=False)
    phase: Mapped[str] = mapped_column(String(32), nullable=False)
    event: Mapped[str] = mapped_column(String(32), nullable=False)
    code: Mapped[str] = mapped_column(String(64), nullable=False)
    counts: Mapped[dict] = mapped_column(JSON, nullable=False, default=dict)


class IndexJobObservation(Base):
    __tablename__ = "index_job_observations"
    __table_args__ = (CheckConstraint("sequence >= 0", name="ck_index_job_observations_sequence"),
                     CheckConstraint("attempt > 0", name="ck_index_observation_attempt"))
    job_id: Mapped[str] = mapped_column(ForeignKey("index_jobs.id", ondelete="CASCADE"), primary_key=True)
    operation_id: Mapped[str] = mapped_column(String(36), nullable=False)
    attempt: Mapped[int] = mapped_column(Integer, nullable=False)
    engine_instance_id: Mapped[str] = mapped_column(String(36), nullable=False)
    sequence: Mapped[int] = mapped_column(BigInteger, nullable=False)
    sampled_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)
    collected_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)
    payload: Mapped[dict] = mapped_column(JSON().with_variant(JSONB(), "postgresql"), nullable=False)


class EngineResourceObservation(Base):
    __tablename__ = "engine_resource_observations"
    __table_args__ = (CheckConstraint("sequence >= 0", name="ck_engine_resource_observations_sequence"),
                     CheckConstraint("slot = 1", name="ck_engine_resource_singleton"))
    slot: Mapped[int] = mapped_column(Integer, primary_key=True)
    engine_instance_id: Mapped[str] = mapped_column(String(36), nullable=False)
    sequence: Mapped[int] = mapped_column(BigInteger, nullable=False)
    sampled_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)
    collected_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)
    payload: Mapped[dict] = mapped_column(JSON().with_variant(JSONB(), "postgresql"), nullable=False)


class ProjectVersion(Base):
    __tablename__ = "project_versions"
    __table_args__ = (
        UniqueConstraint("repository_id", "generation", name="uq_project_versions_generation"),
        CheckConstraint("generation > 0", name="ck_project_versions_generation"),
    )

    id: Mapped[str] = mapped_column(String(36), primary_key=True, default=new_id)
    repository_id: Mapped[str] = mapped_column(ForeignKey(PUBLISH_REPOSITORY_FK, ondelete="RESTRICT"), nullable=False)
    job_id: Mapped[str] = mapped_column(ForeignKey(PUBLISH_JOB_FK, ondelete="RESTRICT"), unique=True, nullable=False)
    generation: Mapped[int] = mapped_column(Integer, nullable=False)
    source: Mapped[str] = mapped_column(String(32), nullable=False)
    commit_sha: Mapped[str | None] = mapped_column(String(64))
    upload_digest: Mapped[str | None] = mapped_column(String(64))
    previous_version_id: Mapped[str | None] = mapped_column(ForeignKey(PROJECT_VERSION_FK, ondelete="RESTRICT"))
    manifest_digest: Mapped[str] = mapped_column(String(64), nullable=False)
    published_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), default=utc_now, nullable=False)


class WorkspacePublishIntent(Base):
    __tablename__ = "workspace_publish_intents"
    __table_args__ = (
        CheckConstraint("publish_slot = 1", name="ck_workspace_publish_slot"),
        CheckConstraint("status IN ('PREPARED','PUBLISHED','COMPLETED')", name="ck_workspace_publish_status"),
        Index(
            "uq_workspace_publish_pending", "repository_id", unique=True,
            postgresql_where=text("status != 'COMPLETED'"),
            sqlite_where=text("status != 'COMPLETED'"),
        ),
    )

    id: Mapped[str] = mapped_column(String(36), primary_key=True, default=new_id)
    repository_id: Mapped[str] = mapped_column(ForeignKey(PUBLISH_REPOSITORY_FK, ondelete="RESTRICT"), nullable=False)
    job_id: Mapped[str] = mapped_column(ForeignKey(PUBLISH_JOB_FK, ondelete="RESTRICT"), nullable=False)
    publish_slot: Mapped[int] = mapped_column(Integer, default=1, nullable=False)
    request_id: Mapped[str] = mapped_column(String(32), unique=True, nullable=False)
    generation: Mapped[int] = mapped_column(Integer, nullable=False)
    active_path: Mapped[str] = mapped_column(String(128), nullable=False)
    staging_path: Mapped[str] = mapped_column(String(512), nullable=False)
    had_active: Mapped[bool] = mapped_column(Boolean, nullable=False)
    previous_tree_digest: Mapped[str | None] = mapped_column(String(64))
    previous_commit_sha: Mapped[str | None] = mapped_column(String(64))
    previous_version_id: Mapped[str | None] = mapped_column(ForeignKey(PROJECT_VERSION_FK, ondelete="RESTRICT"))
    commit_sha: Mapped[str | None] = mapped_column(String(64))
    upload_digest: Mapped[str | None] = mapped_column(String(64))
    manifest_digest: Mapped[str] = mapped_column(String(64), nullable=False)
    status: Mapped[str] = mapped_column(String(32), nullable=False, default="PREPARED")
    created_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), default=utc_now, nullable=False)
    updated_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), default=utc_now, onupdate=utc_now, nullable=False)


class ReindexOutbox(Base):
    __tablename__ = "reindex_outbox"
    __table_args__ = (CheckConstraint("status IN ('PENDING','REQUESTED')", name="ck_reindex_outbox_status"),)

    id: Mapped[str] = mapped_column(String(36), primary_key=True, default=new_id)
    repository_id: Mapped[str] = mapped_column(ForeignKey(PUBLISH_REPOSITORY_FK, ondelete="RESTRICT"), nullable=False)
    version_id: Mapped[str] = mapped_column(ForeignKey(PROJECT_VERSION_FK, ondelete="RESTRICT"), unique=True, nullable=False)
    job_id: Mapped[str] = mapped_column(ForeignKey(PUBLISH_JOB_FK, ondelete="RESTRICT"), nullable=False)
    signal_generation: Mapped[str] = mapped_column(String(32), unique=True, nullable=False)
    status: Mapped[str] = mapped_column(String(32), default="PENDING", nullable=False)
    correlation_id: Mapped[str] = mapped_column(String(128), nullable=False)
    created_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), default=utc_now, nullable=False)
    attempt_count: Mapped[int] = mapped_column(Integer, default=0, nullable=False)
    available_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), default=utc_now, nullable=False)
    last_attempt_at: Mapped[datetime | None] = mapped_column(DateTime(timezone=True))
    last_error_code: Mapped[str | None] = mapped_column(String(64))
    requested_at: Mapped[datetime | None] = mapped_column(DateTime(timezone=True))


class AuditEvent(Base):
    __tablename__ = "audit_events"
    __table_args__ = (Index("ix_audit_resource_created", "resource_id", "created_at"),)

    id: Mapped[str] = mapped_column(String(36), primary_key=True, default=new_id)
    actor_id: Mapped[str | None] = mapped_column(ForeignKey("admin_users.id", ondelete="SET NULL"))
    actor_name: Mapped[str | None] = mapped_column(String(128))
    action: Mapped[str] = mapped_column(String(128), nullable=False)
    resource_type: Mapped[str] = mapped_column(String(64), nullable=False)
    resource_id: Mapped[str | None] = mapped_column(String(36))
    outcome: Mapped[str] = mapped_column(String(32), nullable=False)
    correlation_id: Mapped[str] = mapped_column(String(128), nullable=False)
    details: Mapped[dict] = mapped_column(JSON, nullable=False, default=dict)
    created_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), default=utc_now, nullable=False)
    expires_at: Mapped[datetime | None] = mapped_column(DateTime(timezone=True))


class ApplicationSetting(Base):
    __tablename__ = "application_settings"

    key: Mapped[str] = mapped_column(String(128), primary_key=True)
    value: Mapped[dict] = mapped_column(JSON, nullable=False, default=dict)
    version: Mapped[int] = mapped_column(nullable=False, default=1)
    updated_by: Mapped[str | None] = mapped_column(ForeignKey("admin_users.id", ondelete="SET NULL"))
    updated_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), default=utc_now, onupdate=utc_now, nullable=False)


# MCP memories per space ("global" or a repository UUID).
class Embedding(TypeDecorator):
    """pgvector `vector` without a fixed dimension on PostgreSQL; the same `[x,y,...]` text elsewhere."""

    impl = Text
    cache_ok = True

    def load_dialect_impl(self, dialect):
        if dialect.name == "postgresql":
            return dialect.type_descriptor(_PgVector())
        return dialect.type_descriptor(Text())

    def process_bind_param(self, value, dialect):
        if value is None:
            return None
        return "[" + ",".join(repr(float(item)) for item in value) + "]"

    def process_result_value(self, value, dialect):
        if value is None:
            return None
        if isinstance(value, str):
            body = value.strip()[1:-1].strip()
            return [float(item) for item in body.split(",")] if body else []
        return [float(item) for item in value]


class _PgVector(UserDefinedType):
    cache_ok = True

    def get_col_spec(self, **_kw):
        return "vector"


class MemorySpace(Base):
    __tablename__ = "memory_spaces"

    space: Mapped[str] = mapped_column(String(64), primary_key=True)
    repository_id: Mapped[str | None] = mapped_column(ForeignKey("repositories.id", ondelete="CASCADE"))
    version: Mapped[int] = mapped_column(BigInteger, nullable=False, default=0)
    created_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), default=utc_now, nullable=False)


class MemoryEntry(Base):
    __tablename__ = "memory_entries"

    space: Mapped[str] = mapped_column(ForeignKey("memory_spaces.space", ondelete="CASCADE"), primary_key=True)
    memory_id: Mapped[str] = mapped_column(String(128), primary_key=True)
    body: Mapped[dict] = mapped_column(JSON().with_variant(JSONB(), "postgresql"), nullable=False)
    created_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), default=utc_now, nullable=False)
    updated_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), default=utc_now, onupdate=utc_now, nullable=False)


class MemoryVector(Base):
    __tablename__ = "memory_vectors"
    __table_args__ = (
        ForeignKeyConstraint(["space", "memory_id"], ["memory_entries.space", "memory_entries.memory_id"], ondelete="CASCADE"),
        CheckConstraint("dimension > 0", name="ck_memory_vectors_dimension"),
        Index("ix_memory_vectors_space_profile", "space", "profile"),
    )

    space: Mapped[str] = mapped_column(String(64), primary_key=True)
    memory_id: Mapped[str] = mapped_column(String(128), primary_key=True)
    profile: Mapped[str] = mapped_column(String(128), primary_key=True)
    dimension: Mapped[int] = mapped_column(Integer, nullable=False)
    embedding: Mapped[list | None] = mapped_column(Embedding())
    valid: Mapped[bool] = mapped_column(Boolean, nullable=False, default=True)
