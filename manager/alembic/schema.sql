-- Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
-- Complete database schema (PostgreSQL 18 with pgvector), applied by versions/0001_initial_schema.py.

CREATE EXTENSION IF NOT EXISTS vector;

CREATE TABLE admin_idempotency_requests (
    idempotency_hash character varying(64) NOT NULL,
    request_fingerprint character varying(64) NOT NULL,
    resource_id character varying(36) NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    expires_at timestamp with time zone NOT NULL
);

CREATE TABLE admin_sessions (
    id character varying(36) NOT NULL,
    admin_user_id character varying(36) NOT NULL,
    token_digest character varying(64) NOT NULL,
    csrf_digest character varying(64) NOT NULL,
    created_at timestamp with time zone NOT NULL,
    expires_at timestamp with time zone NOT NULL,
    last_used_at timestamp with time zone NOT NULL,
    revoked_at timestamp with time zone
);

CREATE TABLE admin_users (
    id character varying(36) NOT NULL,
    username character varying(128) NOT NULL,
    password_hash character varying(512) NOT NULL,
    role character varying(32) NOT NULL,
    enabled boolean NOT NULL,
    created_at timestamp with time zone NOT NULL,
    last_login_at timestamp with time zone
);

CREATE TABLE application_settings (
    key character varying(128) NOT NULL,
    value json NOT NULL,
    version integer NOT NULL,
    updated_by character varying(36),
    updated_at timestamp with time zone NOT NULL
);

CREATE TABLE audit_events (
    id character varying(36) NOT NULL,
    actor_id character varying(36),
    actor_name character varying(128),
    action character varying(128) NOT NULL,
    resource_type character varying(64) NOT NULL,
    resource_id character varying(36),
    outcome character varying(32) NOT NULL,
    correlation_id character varying(128) NOT NULL,
    details json NOT NULL,
    created_at timestamp with time zone NOT NULL,
    expires_at timestamp with time zone
);

CREATE TABLE encryption_key_checks (
    key_version character varying(64) NOT NULL,
    nonce bytea NOT NULL,
    ciphertext bytea NOT NULL,
    created_at timestamp with time zone NOT NULL
);

CREATE TABLE engine_resource_observations (
    slot integer NOT NULL,
    engine_instance_id character varying(36) NOT NULL,
    sequence bigint NOT NULL,
    sampled_at timestamp with time zone NOT NULL,
    collected_at timestamp with time zone NOT NULL,
    payload jsonb NOT NULL,
    CONSTRAINT ck_engine_resource_observations_sequence CHECK ((sequence >= 0)),
    CONSTRAINT ck_engine_resource_singleton CHECK ((slot = 1))
);

CREATE SEQUENCE engine_resource_observations_slot_seq
    AS integer
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

ALTER SEQUENCE engine_resource_observations_slot_seq OWNED BY engine_resource_observations.slot;

CREATE TABLE index_job_logs (
    job_id character varying(36) NOT NULL,
    sequence integer NOT NULL,
    "timestamp" timestamp with time zone NOT NULL,
    attempt integer NOT NULL,
    phase character varying(32) NOT NULL,
    event character varying(32) NOT NULL,
    code character varying(64) NOT NULL,
    counts json NOT NULL
);

CREATE TABLE index_job_observations (
    job_id character varying(36) NOT NULL,
    engine_instance_id character varying(36) NOT NULL,
    sequence bigint NOT NULL,
    sampled_at timestamp with time zone NOT NULL,
    collected_at timestamp with time zone NOT NULL,
    payload jsonb NOT NULL,
    operation_id character varying(36) NOT NULL,
    attempt integer NOT NULL,
    CONSTRAINT ck_index_job_observations_sequence CHECK ((sequence >= 0)),
    CONSTRAINT ck_index_observation_attempt CHECK ((attempt > 0))
);

CREATE TABLE index_jobs (
    id character varying(36) NOT NULL,
    operation_id character varying(36) NOT NULL,
    idempotency_hash character varying(64) NOT NULL,
    request_fingerprint character varying(64) NOT NULL,
    mode character varying(16) NOT NULL,
    scope character varying(16) NOT NULL,
    status character varying(16) NOT NULL,
    attempt integer NOT NULL,
    max_attempts integer NOT NULL,
    available_at timestamp with time zone NOT NULL,
    queued_at timestamp with time zone NOT NULL,
    started_at timestamp with time zone,
    completed_at timestamp with time zone,
    expires_at timestamp with time zone NOT NULL,
    lease_owner character varying(128),
    lease_token_hash character varying(64),
    lease_expires_at timestamp with time zone,
    heartbeat_at timestamp with time zone,
    sent_at timestamp with time zone,
    expected_model character varying(32),
    request_snapshots json,
    error_code character varying(64),
    ack json,
    last_engine_sequence integer NOT NULL,
    origin character varying(16) DEFAULT 'manual'::character varying NOT NULL,
    target_revision bigint,
    superseded_by_revision bigint,
    repository_id character varying(36),
    fencing_epoch bigint,
    recompute_embeddings boolean DEFAULT false NOT NULL,
    CONSTRAINT ck_index_jobs_attempt CHECK (((attempt >= 0) AND ((max_attempts >= 1) AND (max_attempts <= 3)))),
    CONSTRAINT ck_index_jobs_epoch CHECK (((fencing_epoch IS NULL) OR (fencing_epoch > 0))),
    CONSTRAINT ck_index_jobs_mode CHECK ((mode IN ('incremental', 'rebuild'))),
    CONSTRAINT ck_index_jobs_model CHECK (((expected_model IS NULL) OR (expected_model IN ('graph-only', 'bge-small', 'jina-code-v2', 'granite-97m', 'embeddings_small')))),
    CONSTRAINT ck_index_jobs_origin CHECK ((origin IN ('manual', 'automatic'))),
    CONSTRAINT ck_index_jobs_scope CHECK (((((scope)::text = 'global'::text) AND (repository_id IS NULL)) OR (((scope)::text = 'repository'::text) AND (repository_id IS NOT NULL)))),
    CONSTRAINT ck_index_jobs_status CHECK ((status IN ('QUEUED', 'RUNNING', 'RECONCILING', 'SUCCESS', 'FAILED', 'UNVERIFIABLE', 'SUPERSEDED'))),
    CONSTRAINT ck_index_jobs_superseded CHECK (((superseded_by_revision IS NULL) OR (superseded_by_revision > 0))),
    CONSTRAINT ck_index_jobs_target CHECK (((target_revision IS NULL) OR (target_revision > 0)))
);

CREATE TABLE index_latest_target (
    slot integer NOT NULL,
    revision bigint NOT NULL,
    snapshots json NOT NULL,
    fingerprint character varying(64) NOT NULL,
    expected_model character varying(32),
    job_id character varying(36),
    fulfilled_revision bigint,
    retry_count integer NOT NULL,
    available_at timestamp with time zone NOT NULL,
    full_required boolean DEFAULT true NOT NULL,
    baseline_model character varying(32),
    CONSTRAINT ck_index_latest_revision CHECK (((revision > 0) AND (retry_count >= 0))),
    CONSTRAINT ck_index_latest_singleton CHECK ((slot = 1))
);

CREATE SEQUENCE index_latest_target_slot_seq
    AS integer
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;

ALTER SEQUENCE index_latest_target_slot_seq OWNED BY index_latest_target.slot;

CREATE TABLE memory_entries (
    space character varying(64) NOT NULL,
    memory_id character varying(128) NOT NULL,
    body jsonb NOT NULL,
    created_at timestamp with time zone NOT NULL,
    updated_at timestamp with time zone NOT NULL
);

CREATE TABLE memory_spaces (
    space character varying(64) NOT NULL,
    repository_id character varying(36),
    version bigint DEFAULT '0'::bigint NOT NULL,
    created_at timestamp with time zone NOT NULL
);

CREATE TABLE memory_vectors (
    space character varying(64) NOT NULL,
    memory_id character varying(128) NOT NULL,
    profile character varying(128) NOT NULL,
    dimension integer NOT NULL,
    embedding vector,
    valid boolean DEFAULT true NOT NULL,
    CONSTRAINT ck_memory_vectors_dimension CHECK ((dimension > 0))
);

CREATE TABLE project_versions (
    id character varying(36) NOT NULL,
    repository_id character varying(36) NOT NULL,
    job_id character varying(36) NOT NULL,
    generation integer NOT NULL,
    source character varying(32) NOT NULL,
    commit_sha character varying(64),
    previous_version_id character varying(36),
    manifest_digest character varying(64) NOT NULL,
    published_at timestamp with time zone NOT NULL,
    upload_digest character varying(64),
    CONSTRAINT ck_project_versions_generation CHECK ((generation > 0))
);

CREATE TABLE provider_credentials (
    id character varying(36) NOT NULL,
    repository_id character varying(36) NOT NULL,
    provider character varying(32) NOT NULL,
    credential_type character varying(64) NOT NULL,
    encrypted_value bytea NOT NULL,
    nonce bytea NOT NULL,
    encrypted_dek bytea NOT NULL,
    dek_nonce bytea NOT NULL,
    algorithm character varying(32) NOT NULL,
    wrapping_algorithm character varying(32) NOT NULL,
    key_version character varying(64) NOT NULL,
    schema_version integer NOT NULL,
    masked_value character varying(64) NOT NULL,
    is_active boolean NOT NULL,
    created_at timestamp with time zone NOT NULL,
    rotated_at timestamp with time zone
);

CREATE TABLE reindex_outbox (
    id character varying(36) NOT NULL,
    repository_id character varying(36) NOT NULL,
    version_id character varying(36) NOT NULL,
    job_id character varying(36) NOT NULL,
    signal_generation character varying(32) NOT NULL,
    status character varying(32) NOT NULL,
    correlation_id character varying(128) NOT NULL,
    created_at timestamp with time zone NOT NULL,
    requested_at timestamp with time zone,
    attempt_count integer DEFAULT 0 NOT NULL,
    available_at timestamp with time zone DEFAULT now() NOT NULL,
    last_attempt_at timestamp with time zone,
    last_error_code character varying(64),
    CONSTRAINT ck_reindex_outbox_status CHECK ((status IN ('PENDING', 'REQUESTED')))
);

CREATE TABLE repositories (
    id character varying(36) NOT NULL,
    project_name character varying(128) NOT NULL,
    display_name character varying(200) NOT NULL,
    provider character varying(32) NOT NULL,
    repository_url text,
    remote_repository_id character varying(255),
    owner character varying(200),
    name character varying(200),
    target_branch character varying(255),
    enabled boolean NOT NULL,
    automatic_update_enabled boolean NOT NULL,
    status character varying(32) NOT NULL,
    current_commit_sha character varying(64),
    previous_commit_sha character varying(64),
    last_received_commit_sha character varying(64),
    last_synchronized_at timestamp with time zone,
    created_at timestamp with time zone NOT NULL,
    updated_at timestamp with time zone NOT NULL,
    deleted_at timestamp with time zone,
    workspace_released_at timestamp with time zone
);

CREATE TABLE repository_index_targets (
    repository_id character varying(36) NOT NULL,
    revision bigint NOT NULL,
    snapshots json NOT NULL,
    fingerprint character varying(64) NOT NULL,
    expected_model character varying(32),
    job_id character varying(36),
    fulfilled_revision bigint,
    full_required boolean DEFAULT true NOT NULL,
    baseline_model character varying(32),
    retry_count integer NOT NULL,
    available_at timestamp with time zone NOT NULL,
    fencing_epoch bigint NOT NULL,
    last_admitted_at timestamp with time zone,
    CONSTRAINT ck_repository_target_counters CHECK (((revision > 0) AND (retry_count >= 0) AND (fencing_epoch >= 0)))
);

CREATE TABLE repository_resource_observations (
    repository_id character varying(36) NOT NULL,
    role character varying(16) NOT NULL,
    engine_instance_id character varying(36) NOT NULL,
    sequence bigint NOT NULL,
    sampled_at timestamp with time zone NOT NULL,
    collected_at timestamp with time zone NOT NULL,
    payload jsonb NOT NULL,
    CONSTRAINT ck_repository_resource_role CHECK (((role IN ('reader', 'builder')) AND (sequence >= 0)))
);

CREATE TABLE repository_runtimes (
    repository_id character varying(36) NOT NULL,
    endpoint_key character varying(64) NOT NULL,
    state character varying(16) NOT NULL,
    routing_epoch bigint NOT NULL,
    updated_at timestamp with time zone NOT NULL,
    git_last_admitted_at timestamp with time zone,
    CONSTRAINT ck_repository_runtime_epoch CHECK ((routing_epoch > 0)),
    CONSTRAINT ck_repository_runtime_state CHECK ((state IN ('pending', 'shadow', 'active', 'tombstoned')))
);

CREATE TABLE runtime_admission_slots (
    kind character varying(16) NOT NULL,
    slot integer NOT NULL,
    repository_id character varying(36),
    job_id character varying(36),
    owner character varying(128),
    token_hash character varying(64),
    epoch bigint NOT NULL,
    lease_expires_at timestamp with time zone,
    heartbeat_at timestamp with time zone,
    CONSTRAINT ck_runtime_admission_slot CHECK (((kind IN ('builder', 'git', 'publisher')) AND (slot > 0) AND (epoch >= 0)))
);

CREATE TABLE update_jobs (
    id character varying(36) NOT NULL,
    repository_id character varying(36),
    webhook_event_id character varying(36),
    retry_of_job_id character varying(36),
    source character varying(32) NOT NULL,
    branch character varying(255),
    requested_commit_sha character varying(64),
    previous_commit_sha character varying(64),
    deployed_commit_sha character varying(64),
    upload_digest character varying(64),
    status character varying(32) NOT NULL,
    attempt integer NOT NULL,
    max_attempts integer NOT NULL,
    available_at timestamp with time zone NOT NULL,
    lease_owner character varying(128),
    lease_token_hash character varying(64),
    lease_expires_at timestamp with time zone,
    heartbeat_at timestamp with time zone,
    worker_id character varying(128),
    correlation_id character varying(128) NOT NULL,
    queued_at timestamp with time zone NOT NULL,
    created_at timestamp with time zone NOT NULL,
    updated_at timestamp with time zone NOT NULL,
    started_at timestamp with time zone,
    completed_at timestamp with time zone,
    duration_seconds double precision,
    error_code character varying(64),
    error_message text,
    expires_at timestamp with time zone NOT NULL
);

CREATE TABLE webhook_dedupe_keys (
    idempotency_key character varying(64) NOT NULL,
    payload_digest character varying(64) NOT NULL,
    event_id character varying(36) NOT NULL,
    job_id character varying(36),
    created_at timestamp with time zone NOT NULL,
    expires_at timestamp with time zone NOT NULL
);

CREATE TABLE webhook_events (
    id character varying(36) NOT NULL,
    webhook_id character varying(36),
    repository_id character varying(36),
    provider character varying(32) NOT NULL,
    remote_repository_id character varying(255),
    delivery_id character varying(255),
    event_type character varying(128) NOT NULL,
    ref character varying(512),
    branch character varying(255),
    commit_sha character varying(64),
    payload_digest character varying(64) NOT NULL,
    validation_status character varying(32) NOT NULL,
    disposition character varying(32) NOT NULL,
    reason_code character varying(64),
    correlation_id character varying(128) NOT NULL,
    received_at timestamp with time zone NOT NULL,
    expires_at timestamp with time zone NOT NULL
);

CREATE TABLE webhooks (
    id character varying(36) NOT NULL,
    repository_id character varying(36) NOT NULL,
    provider character varying(32) NOT NULL,
    endpoint_url text NOT NULL,
    remote_hook_id character varying(255),
    registration_status character varying(32) NOT NULL,
    enabled boolean NOT NULL,
    secret_credential_id character varying(36) NOT NULL,
    encrypted_secret bytea NOT NULL,
    nonce bytea NOT NULL,
    encrypted_dek bytea NOT NULL,
    dek_nonce bytea NOT NULL,
    key_version character varying(64) NOT NULL,
    created_at timestamp with time zone NOT NULL,
    updated_at timestamp with time zone NOT NULL,
    last_registered_at timestamp with time zone,
    pending_operation character varying(16)
);

CREATE TABLE workspace_publish_intents (
    id character varying(36) NOT NULL,
    repository_id character varying(36) NOT NULL,
    job_id character varying(36) NOT NULL,
    publish_slot integer NOT NULL,
    request_id character varying(32) NOT NULL,
    generation integer NOT NULL,
    active_path character varying(128) NOT NULL,
    staging_path character varying(512) NOT NULL,
    had_active boolean NOT NULL,
    previous_tree_digest character varying(64),
    previous_commit_sha character varying(64),
    previous_version_id character varying(36),
    commit_sha character varying(64),
    manifest_digest character varying(64) NOT NULL,
    status character varying(32) NOT NULL,
    created_at timestamp with time zone NOT NULL,
    updated_at timestamp with time zone NOT NULL,
    upload_digest character varying(64),
    CONSTRAINT ck_workspace_publish_slot CHECK ((publish_slot = 1)),
    CONSTRAINT ck_workspace_publish_status CHECK ((status IN ('PREPARED', 'PUBLISHED', 'COMPLETED')))
);

ALTER TABLE ONLY engine_resource_observations ALTER COLUMN slot SET DEFAULT nextval('engine_resource_observations_slot_seq'::regclass);

ALTER TABLE ONLY index_latest_target ALTER COLUMN slot SET DEFAULT nextval('index_latest_target_slot_seq'::regclass);

ALTER TABLE ONLY admin_idempotency_requests
    ADD CONSTRAINT admin_idempotency_requests_pkey PRIMARY KEY (idempotency_hash);

ALTER TABLE ONLY admin_sessions
    ADD CONSTRAINT admin_sessions_pkey PRIMARY KEY (id);

ALTER TABLE ONLY admin_sessions
    ADD CONSTRAINT admin_sessions_token_digest_key UNIQUE (token_digest);

ALTER TABLE ONLY admin_users
    ADD CONSTRAINT admin_users_pkey PRIMARY KEY (id);

ALTER TABLE ONLY admin_users
    ADD CONSTRAINT admin_users_username_key UNIQUE (username);

ALTER TABLE ONLY application_settings
    ADD CONSTRAINT application_settings_pkey PRIMARY KEY (key);

ALTER TABLE ONLY audit_events
    ADD CONSTRAINT audit_events_pkey PRIMARY KEY (id);

ALTER TABLE ONLY encryption_key_checks
    ADD CONSTRAINT encryption_key_checks_pkey PRIMARY KEY (key_version);

ALTER TABLE ONLY engine_resource_observations
    ADD CONSTRAINT engine_resource_observations_pkey PRIMARY KEY (slot);

ALTER TABLE ONLY index_job_logs
    ADD CONSTRAINT index_job_logs_pkey PRIMARY KEY (job_id, sequence);

ALTER TABLE ONLY index_job_observations
    ADD CONSTRAINT index_job_observations_pkey PRIMARY KEY (job_id);

ALTER TABLE ONLY index_jobs
    ADD CONSTRAINT index_jobs_idempotency_hash_key UNIQUE (idempotency_hash);

ALTER TABLE ONLY index_jobs
    ADD CONSTRAINT index_jobs_operation_id_key UNIQUE (operation_id);

ALTER TABLE ONLY index_jobs
    ADD CONSTRAINT index_jobs_pkey PRIMARY KEY (id);

ALTER TABLE ONLY index_latest_target
    ADD CONSTRAINT index_latest_target_pkey PRIMARY KEY (slot);

ALTER TABLE ONLY memory_entries
    ADD CONSTRAINT memory_entries_pkey PRIMARY KEY (space, memory_id);

ALTER TABLE ONLY memory_spaces
    ADD CONSTRAINT memory_spaces_pkey PRIMARY KEY (space);

ALTER TABLE ONLY memory_vectors
    ADD CONSTRAINT memory_vectors_pkey PRIMARY KEY (space, memory_id, profile);

ALTER TABLE ONLY project_versions
    ADD CONSTRAINT project_versions_job_id_key UNIQUE (job_id);

ALTER TABLE ONLY project_versions
    ADD CONSTRAINT project_versions_pkey PRIMARY KEY (id);

ALTER TABLE ONLY provider_credentials
    ADD CONSTRAINT provider_credentials_pkey PRIMARY KEY (id);

ALTER TABLE ONLY reindex_outbox
    ADD CONSTRAINT reindex_outbox_pkey PRIMARY KEY (id);

ALTER TABLE ONLY reindex_outbox
    ADD CONSTRAINT reindex_outbox_signal_generation_key UNIQUE (signal_generation);

ALTER TABLE ONLY reindex_outbox
    ADD CONSTRAINT reindex_outbox_version_id_key UNIQUE (version_id);

ALTER TABLE ONLY repositories
    ADD CONSTRAINT repositories_pkey PRIMARY KEY (id);

ALTER TABLE ONLY repository_index_targets
    ADD CONSTRAINT repository_index_targets_pkey PRIMARY KEY (repository_id);

ALTER TABLE ONLY repository_resource_observations
    ADD CONSTRAINT repository_resource_observations_pkey PRIMARY KEY (repository_id, role);

ALTER TABLE ONLY repository_runtimes
    ADD CONSTRAINT repository_runtimes_endpoint_key_key UNIQUE (endpoint_key);

ALTER TABLE ONLY repository_runtimes
    ADD CONSTRAINT repository_runtimes_pkey PRIMARY KEY (repository_id);

ALTER TABLE ONLY runtime_admission_slots
    ADD CONSTRAINT runtime_admission_slots_pkey PRIMARY KEY (kind, slot);

ALTER TABLE ONLY update_jobs
    ADD CONSTRAINT update_jobs_pkey PRIMARY KEY (id);

ALTER TABLE ONLY update_jobs
    ADD CONSTRAINT update_jobs_webhook_event_id_key UNIQUE (webhook_event_id);

ALTER TABLE ONLY admin_users
    ADD CONSTRAINT uq_admin_role_v1 UNIQUE (role);

ALTER TABLE ONLY project_versions
    ADD CONSTRAINT uq_project_versions_generation UNIQUE (repository_id, generation);

ALTER TABLE ONLY repositories
    ADD CONSTRAINT uq_repository_provider_remote_id UNIQUE (provider, remote_repository_id);

ALTER TABLE ONLY webhooks
    ADD CONSTRAINT uq_webhook_provider_remote UNIQUE (provider, remote_hook_id);

ALTER TABLE ONLY webhook_dedupe_keys
    ADD CONSTRAINT webhook_dedupe_keys_pkey PRIMARY KEY (idempotency_key);

ALTER TABLE ONLY webhook_events
    ADD CONSTRAINT webhook_events_pkey PRIMARY KEY (id);

ALTER TABLE ONLY webhooks
    ADD CONSTRAINT webhooks_pkey PRIMARY KEY (id);

ALTER TABLE ONLY webhooks
    ADD CONSTRAINT webhooks_repository_id_key UNIQUE (repository_id);

ALTER TABLE ONLY workspace_publish_intents
    ADD CONSTRAINT workspace_publish_intents_pkey PRIMARY KEY (id);

ALTER TABLE ONLY workspace_publish_intents
    ADD CONSTRAINT workspace_publish_intents_request_id_key UNIQUE (request_id);

CREATE INDEX ix_admin_idempotency_expiry ON admin_idempotency_requests USING btree (expires_at);

CREATE INDEX ix_audit_resource_created ON audit_events USING btree (resource_id, created_at);

CREATE INDEX ix_index_jobs_expiry ON index_jobs USING btree (expires_at);

CREATE INDEX ix_index_jobs_fifo ON index_jobs USING btree (status, available_at, queued_at, id);

CREATE INDEX ix_memory_vectors_space_profile ON memory_vectors USING btree (space, profile);

CREATE INDEX ix_repositories_created_id ON repositories USING btree (created_at, id);

CREATE INDEX ix_update_jobs_expiry ON update_jobs USING btree (expires_at);

CREATE INDEX ix_update_jobs_fifo ON update_jobs USING btree (repository_id, status, available_at, queued_at, id);

CREATE INDEX ix_webhook_dedupe_keys_expiry ON webhook_dedupe_keys USING btree (expires_at);

CREATE INDEX ix_webhook_events_expiry ON webhook_events USING btree (expires_at);

CREATE INDEX ix_webhook_events_repository_received ON webhook_events USING btree (repository_id, received_at, id);

CREATE UNIQUE INDEX uq_index_jobs_active ON index_jobs USING btree (scope) WHERE (((scope)::text = 'global'::text) AND (status IN ('RUNNING', 'RECONCILING')));

CREATE UNIQUE INDEX uq_index_jobs_automatic_pending ON index_jobs USING btree (scope) WHERE (((scope)::text = 'global'::text) AND ((origin)::text = 'automatic'::text) AND ((status)::text = 'QUEUED'::text));

CREATE UNIQUE INDEX uq_provider_credentials_active ON provider_credentials USING btree (repository_id, credential_type) WHERE is_active;

CREATE UNIQUE INDEX uq_repositories_active_project_name ON repositories USING btree (project_name) WHERE (deleted_at IS NULL);

CREATE UNIQUE INDEX uq_repository_index_active ON index_jobs USING btree (repository_id) WHERE (((scope)::text = 'repository'::text) AND (status IN ('RUNNING', 'RECONCILING')));

CREATE UNIQUE INDEX uq_repository_index_pending ON index_jobs USING btree (repository_id) WHERE (((scope)::text = 'repository'::text) AND ((origin)::text = 'automatic'::text) AND ((status)::text = 'QUEUED'::text));

CREATE UNIQUE INDEX uq_update_jobs_active_lease ON update_jobs USING btree (repository_id) WHERE (lease_expires_at IS NOT NULL);

CREATE UNIQUE INDEX uq_workspace_publish_pending ON workspace_publish_intents USING btree (repository_id) WHERE ((status)::text <> 'COMPLETED'::text);

ALTER TABLE ONLY admin_sessions
    ADD CONSTRAINT admin_sessions_admin_user_id_fkey FOREIGN KEY (admin_user_id) REFERENCES admin_users(id) ON DELETE CASCADE;

ALTER TABLE ONLY application_settings
    ADD CONSTRAINT application_settings_updated_by_fkey FOREIGN KEY (updated_by) REFERENCES admin_users(id) ON DELETE SET NULL;

ALTER TABLE ONLY audit_events
    ADD CONSTRAINT audit_events_actor_id_fkey FOREIGN KEY (actor_id) REFERENCES admin_users(id) ON DELETE SET NULL;

ALTER TABLE ONLY index_jobs
    ADD CONSTRAINT fk_index_job_repository FOREIGN KEY (repository_id) REFERENCES repositories(id) ON DELETE RESTRICT;

ALTER TABLE ONLY index_job_logs
    ADD CONSTRAINT index_job_logs_job_id_fkey FOREIGN KEY (job_id) REFERENCES index_jobs(id) ON DELETE CASCADE;

ALTER TABLE ONLY index_job_observations
    ADD CONSTRAINT index_job_observations_job_id_fkey FOREIGN KEY (job_id) REFERENCES index_jobs(id) ON DELETE CASCADE;

ALTER TABLE ONLY memory_entries
    ADD CONSTRAINT memory_entries_space_fkey FOREIGN KEY (space) REFERENCES memory_spaces(space) ON DELETE CASCADE;

ALTER TABLE ONLY memory_spaces
    ADD CONSTRAINT memory_spaces_repository_id_fkey FOREIGN KEY (repository_id) REFERENCES repositories(id) ON DELETE CASCADE;

ALTER TABLE ONLY memory_vectors
    ADD CONSTRAINT memory_vectors_space_memory_id_fkey FOREIGN KEY (space, memory_id) REFERENCES memory_entries(space, memory_id) ON DELETE CASCADE;

ALTER TABLE ONLY project_versions
    ADD CONSTRAINT project_versions_job_id_fkey FOREIGN KEY (job_id) REFERENCES update_jobs(id) ON DELETE RESTRICT;

ALTER TABLE ONLY project_versions
    ADD CONSTRAINT project_versions_previous_version_id_fkey FOREIGN KEY (previous_version_id) REFERENCES project_versions(id) ON DELETE RESTRICT;

ALTER TABLE ONLY project_versions
    ADD CONSTRAINT project_versions_repository_id_fkey FOREIGN KEY (repository_id) REFERENCES repositories(id) ON DELETE RESTRICT;

ALTER TABLE ONLY provider_credentials
    ADD CONSTRAINT provider_credentials_repository_id_fkey FOREIGN KEY (repository_id) REFERENCES repositories(id) ON DELETE CASCADE;

ALTER TABLE ONLY reindex_outbox
    ADD CONSTRAINT reindex_outbox_job_id_fkey FOREIGN KEY (job_id) REFERENCES update_jobs(id) ON DELETE RESTRICT;

ALTER TABLE ONLY reindex_outbox
    ADD CONSTRAINT reindex_outbox_repository_id_fkey FOREIGN KEY (repository_id) REFERENCES repositories(id) ON DELETE RESTRICT;

ALTER TABLE ONLY reindex_outbox
    ADD CONSTRAINT reindex_outbox_version_id_fkey FOREIGN KEY (version_id) REFERENCES project_versions(id) ON DELETE RESTRICT;

ALTER TABLE ONLY repository_index_targets
    ADD CONSTRAINT repository_index_targets_repository_id_fkey FOREIGN KEY (repository_id) REFERENCES repositories(id) ON DELETE RESTRICT;

ALTER TABLE ONLY repository_resource_observations
    ADD CONSTRAINT repository_resource_observations_repository_id_fkey FOREIGN KEY (repository_id) REFERENCES repositories(id) ON DELETE RESTRICT;

ALTER TABLE ONLY repository_runtimes
    ADD CONSTRAINT repository_runtimes_repository_id_fkey FOREIGN KEY (repository_id) REFERENCES repositories(id) ON DELETE RESTRICT;

ALTER TABLE ONLY runtime_admission_slots
    ADD CONSTRAINT runtime_admission_slots_repository_id_fkey FOREIGN KEY (repository_id) REFERENCES repositories(id) ON DELETE RESTRICT;

ALTER TABLE ONLY update_jobs
    ADD CONSTRAINT update_jobs_repository_id_fkey FOREIGN KEY (repository_id) REFERENCES repositories(id) ON DELETE SET NULL;

ALTER TABLE ONLY update_jobs
    ADD CONSTRAINT update_jobs_retry_of_job_id_fkey FOREIGN KEY (retry_of_job_id) REFERENCES update_jobs(id) ON DELETE SET NULL;

ALTER TABLE ONLY update_jobs
    ADD CONSTRAINT update_jobs_webhook_event_id_fkey FOREIGN KEY (webhook_event_id) REFERENCES webhook_events(id) ON DELETE SET NULL;

ALTER TABLE ONLY webhook_events
    ADD CONSTRAINT webhook_events_repository_id_fkey FOREIGN KEY (repository_id) REFERENCES repositories(id) ON DELETE SET NULL;

ALTER TABLE ONLY webhook_events
    ADD CONSTRAINT webhook_events_webhook_id_fkey FOREIGN KEY (webhook_id) REFERENCES webhooks(id) ON DELETE SET NULL;

ALTER TABLE ONLY webhooks
    ADD CONSTRAINT webhooks_repository_id_fkey FOREIGN KEY (repository_id) REFERENCES repositories(id) ON DELETE CASCADE;

ALTER TABLE ONLY workspace_publish_intents
    ADD CONSTRAINT workspace_publish_intents_job_id_fkey FOREIGN KEY (job_id) REFERENCES update_jobs(id) ON DELETE RESTRICT;

ALTER TABLE ONLY workspace_publish_intents
    ADD CONSTRAINT workspace_publish_intents_previous_version_id_fkey FOREIGN KEY (previous_version_id) REFERENCES project_versions(id) ON DELETE RESTRICT;

ALTER TABLE ONLY workspace_publish_intents
    ADD CONSTRAINT workspace_publish_intents_repository_id_fkey FOREIGN KEY (repository_id) REFERENCES repositories(id) ON DELETE RESTRICT;
