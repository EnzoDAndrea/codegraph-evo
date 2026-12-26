// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
export interface Page<T> {
  items: T[];
  nextCursor: string | null;
}

export interface AdminSession {
  userId: string;
  username: string;
  role: "ADMIN";
  expiresAt: string;
}

export interface Repository {
  id: string;
  projectName: string;
  displayName: string;
  provider: string;
  repositoryUrl: string | null;
  owner: string | null;
  name: string | null;
  targetBranch: string | null;
  workspaceDirectory: string;
  enabled: boolean;
  automaticUpdateEnabled: boolean;
  status: string;
  deployedCommitSha: string | null;
  previousDeployedCommitSha: string | null;
  latestWebhookCommitSha: string | null;
  credential: {
    credentialConfigured: boolean;
    credentialType: string | null;
    maskedValue: string | null;
    lastUpdatedAt: string | null;
  };
  lastSynchronizedAt: string | null;
  createdAt: string;
  updatedAt: string;
}

export interface Webhook {
  id: string;
  repositoryId: string;
  provider: string;
  enabled: boolean;
  registrationStatus: string;
  endpointUrl: string;
  remoteWebhookId: string | null;
  secretConfigured: boolean;
  lastRegisteredAt: string | null;
}

export interface EventRecord {
  id: string;
  provider: string;
  repositoryId: string | null;
  branch: string | null;
  commitSha: string | null;
  eventType: string;
  validationStatus: string;
  disposition: string;
  correlationId: string;
  receivedAt: string;
}

export interface Job {
  id: string;
  repositoryId: string | null;
  webhookEventId: string | null;
  source: string;
  branch: string | null;
  requestedCommitSha: string | null;
  previousCommitSha: string | null;
  deployedCommitSha: string | null;
  status: string;
  attempt: number;
  maxAttempts: number;
  queuedAt: string;
  startedAt: string | null;
  completedAt: string | null;
  durationSeconds: number | null;
  errorCode: string | null;
  errorMessage: string | null;
  worker: string | null;
  correlationId: string;
  // derived by the API from the index jobs; `status` is the persisted state.
  indexing?: { state: "indexed" | "indexing" | "superseded" | "index_failed" | "not_requested" | "not_applicable"; indexJobId: string | null; indexStatus: string | null; matchedBy: "ack_snapshot" | "later_index" | null } | null;
  displayStatus?: string | null;
}

export interface JobLogEntry {
  timestamp: string;
  level: string;
  event: string;
  state: string;
  errorCode: string | null;
  correlationId: string;
  details: Record<string, unknown>;
}

export interface VersionRecord {
  id: string;
  source: string;
  commitSha: string | null;
  archiveDigest: string | null;
  previousVersionId: string | null;
  jobId: string;
  publishedAt: string;
}

export interface RuntimeSettings {
  /** Manual archive upload (manager API): compressed size, extracted size and extracted file count. */
  maxUploadSizeMb: number;
  maxExtractedSizeMb: number;
  maxExtractedFiles: number;
  /** limits of every published workspace (Git sync and upload), enforced by the publisher. */
  workspaceMaxSizeMb: number;
  workspaceMaxFiles: number;
  retryDelaysSeconds: number[];
  maxAttempts: number;
  webhookRateLimitPerMinute: number;
}

export interface ServiceStatus {
  checkedAt: string;
  database: string;
  codegraph: string;
  worker: string;
}

export interface OperationsSummary {
  repositoryCount: number;
  syncedRepositoryCount: number;
  activeJobCount: number;
  failedJobCount: number;
  recentEvents: EventRecord[];
  recentJobs: Job[];
  services: ServiceStatus;
}

export interface IndexStatus {
  served?: { generation: string; revision: string | null; treeDigest: string; modelProfile: string } | null;
  latest?: { targetRevision: number; modelProfile: string | null; fullRequired: boolean; snapshots: NonNullable<IndexJob["ack"]>["snapshots"] } | null;
  freshness?: "aligned" | "stale" | "unknown";
  runtimeState?: "pending" | "shadow" | "active" | "tombstoned";
  routingEpoch?: number | null;
  queryAvailable?: boolean;
  queryGeneration?: { servedGeneration: string; servedTargetRevision: number | null; latestTargetRevision: number | null; servedModelProfile: string; freshness: "aligned" | "stale" | "unknown"; observedAt: string | null } | null;
  repositoryId: string;
  observedAt: string;
  status: "aligned" | "stale" | "unknown" | "unavailable";
  reasonCode: string;
  published: { commitSha: string | null; generation: number; jobId: string } | null;
  indexed: { commitSha: string | null; publishGeneration: number | null; indexGeneration: number | null; indexedAt: string | null; fileCount: number | null } | null;
  engine: { version: string | null; revision: string | null; sourceRevision: string | null } | null;
  rebuildVerified: boolean;
}

export interface IndexJob {
  id: string;
  operationId: string;
  mode: "incremental" | "rebuild";
  /** the rebuild recomputes every embedding instead of reusing the verified cache. */
  recomputeEmbeddings?: boolean;
  scope: "global" | "repository";
  repositoryId?: string | null;
  origin: "manual" | "automatic";
  targetRevision: number | null;
  supersededByRevision: number | null;
  status: "QUEUED" | "RUNNING" | "RECONCILING" | "SUCCESS" | "FAILED" | "UNVERIFIABLE" | "SUPERSEDED";
  attempt: number;
  queuedAt: string;
  startedAt: string | null;
  completedAt: string | null;
  errorCode: string | null;
  ack: {
    operationId: string; attempt: number; scope: "global" | "repository"; repositoryId?: string; fencingEpoch?: number; servedGeneration?: string; generation: number; model: string;
    graph: "complete" | "failed"; embedding: "complete" | "not_required" | "failed";
    persistence: "complete" | "failed";
    snapshots: { repositoryId: string; jobId: string; publishGeneration: number; commitSha: string | null; treeDigest: string }[];
  } | null;
}

export interface IndexLog {
  sequence: number;
  timestamp: string;
  attempt: number;
  phase: string;
  event: string;
  code: string;
  counts: Record<string, number>;
}

export interface IndexProgress {
  engineInstanceId: string; sequence: number; sampledAt: string; collectedAt: string;
  lastAdvancedAt: string | null; generation: number | null; model: string;
  phase: "preparation" | "waiting" | "parsing" | "linking" | "embedding" | "pruning" | "persistence" | "publication" | "idle";
  phaseState: "running" | "completed" | "not_required";
  unit: "files" | "symbols" | "batches" | null;
  processed: number | null; total: number | null; succeeded: number | null;
  skipped: number | null; failed: number | null; totalRevision: number; totalChanged: boolean;
  counterState: "known" | "unknown_total" | "empty" | "not_required" | "inconsistent";
  percent: number | null;
}

export interface IndexObservation {
  jobId: string; operationId: string; attempt: number; observedAt: string;
  state: "fresh" | "stale" | "unavailable"; reasonCode: string | null;
  progress: IndexProgress | null; refreshIntervalSeconds: number; staleAfterSeconds: number;
}

export interface EngineResourceSample {
  engineInstanceId: string; sequence: number; sampledAt: string; collectedAt: string;
  source: "cgroup_v1" | "cgroup_v2"; scope: "engine_container"; windowSeconds: number | null;
  cpuCores: number | null; cpuLimitCores: number | null; cpuPercent: number | null;
  cpuLimitState: "finite" | "unlimited" | "unavailable";
  cpuLimitVisibility: "complete" | "partial" | "unavailable";
  memoryBytes: number | null; memoryLimitBytes: number | null; memoryPercent: number | null;
  memoryLimitState: "finite" | "unlimited" | "unavailable";
  memoryLimitVisibility: "complete" | "partial" | "unavailable"; memoryIncludesCache: true;
  /** the highest sample of the last operation of a builder. */
  peakMemoryBytes?: number | null; peakOperationId?: string | null;
}

/** a builder that is a Job is normally `off`; `always_on` is the container beside the reader. */
export type BuilderLifecycle = "off" | "starting" | "running" | "always_on";
export interface EngineResources {
  observedAt: string; state: "fresh" | "stale" | "unavailable"; reasonCode: string | null;
  sample: EngineResourceSample | null; thresholds: { warningPercent: number; criticalPercent: number };
  refreshIntervalSeconds: number; staleAfterSeconds: number;
}
