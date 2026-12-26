// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
export function newIdempotencyKey(): string {
  const bytes = crypto.getRandomValues(new Uint8Array(16));
  bytes[6] = (bytes[6] & 0x0f) | 0x40;
  bytes[8] = (bytes[8] & 0x3f) | 0x80;
  const hex = Array.from(bytes, (byte) => byte.toString(16).padStart(2, "0")).join("");
  return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`;
}

export class ApiFailure extends Error {
  readonly status: number;
  readonly code: string;

  constructor(status: number, code: string) {
    super(code);
    this.status = status;
    this.code = code;
  }
}

let csrfToken: string | null = null;

async function request<T>(path: string, init: RequestInit = {}, csrfRetried = false): Promise<T> {
  const method = (init.method ?? "GET").toUpperCase();
  const requiresCsrf = !["GET", "HEAD", "OPTIONS"].includes(method)
    && !(method === "POST" && path.endsWith("/auth/bootstrap"))
    && !(method === "POST" && path.endsWith("/auth/session"));
  const headers = new Headers(init.headers);
  if (init.body && !(init.body instanceof FormData)) headers.set("Content-Type", "application/json");
  if (requiresCsrf) {
    if (!csrfToken) {
      const tokenResponse = await fetch("/api/v1/auth/csrf", { credentials: "same-origin" });
      if (!tokenResponse.ok) throw new ApiFailure(tokenResponse.status, "CSRF_UNAVAILABLE");
      csrfToken = (await tokenResponse.json() as { csrfToken: string }).csrfToken;
    }
    headers.set("X-CSRF-Token", csrfToken);
  }
  const response = await fetch(`/api/v1${path}`, { ...init, method, headers, credentials: "same-origin" });
  if (response.status === 401 || response.status === 403) csrfToken = null;
  if (response.status === 204) return undefined as T;
  const payload = await response.json().catch(() => ({})) as { code?: string; detail?: { code?: string } };
  if (!response.ok) {
    const failure = new ApiFailure(response.status, payload.code ?? payload.detail?.code ?? `HTTP_${response.status}`);
    if (requiresCsrf && !csrfRetried && failure.code === "CSRF_VALIDATION_FAILED") {
      csrfToken = null;
      return request<T>(path, init, true);
    }
    throw failure;
  }
  return payload as T;
}

export const api = {
  get: <T,>(path: string, signal?: AbortSignal) => request<T>(path, { signal }),
  post: <T,>(path: string, body?: unknown, idempotencyKey?: string, extraHeaders?: HeadersInit) => request<T>(path, {
    method: "POST",
    headers: { ...(extraHeaders ?? {}), ...(idempotencyKey ? { "Idempotency-Key": idempotencyKey } : {}) },
    body: body === undefined ? undefined : JSON.stringify(body),
  }),
  patch: <T,>(path: string, body: unknown) => request<T>(path, {
    method: "PATCH", headers: { "Content-Type": "application/merge-patch+json" }, body: JSON.stringify(body),
  }),
  put: <T,>(path: string, body: unknown) => request<T>(path, { method: "PUT", body: JSON.stringify(body) }),
  delete: <T,>(path: string) => request<T>(path, { method: "DELETE" }),
  clearCsrf: () => { csrfToken = null; },
};

export function safeError(error: unknown): string {
  if (!(error instanceof ApiFailure)) return "Something went wrong. Try again in a moment.";
  const messages: Record<string, string> = {
    INVALID_CREDENTIALS: "Invalid username or password.",
    RATE_LIMITED: "Too many attempts. Wait before trying again.",
    ADMIN_ALREADY_BOOTSTRAPPED: "The initial setup is already complete.",
    BOOTSTRAP_TOKEN_INVALID: "Invalid setup token.",
    BOOTSTRAP_NOT_CONFIGURED: "The operator has not enabled the initial setup.",
    REPOSITORY_ALREADY_EXISTS: "A repository with this identifier already exists.",
    REPOSITORY_NAME_RELEASING: "The deleted repository with this identifier is still being removed; try again in a moment.",
    REPOSITORY_SYNC_UNAVAILABLE: "Sync is not available for this repository.",
    ROLLBACK_UNAVAILABLE: "This version cannot be restored through Git.",
    VERSION_NOT_FOUND: "The selected version is not available.",
    REPOSITORY_NOT_FOUND: "The repository no longer exists: it was removed.",
    INDEX_NO_PUBLISHED_VERSION: "The repository has no published version yet: sync it or upload an archive before indexing it.",
    INDEX_BUSY: "An index operation is already running. Wait for it to finish.",
    SETTINGS_INVALID: "The limits set in the manager’s environment are not valid.",
    JOB_RETRY_UNAVAILABLE: "This job cannot be retried.",
    PUBLIC_REPOSITORY_UNAVAILABLE: "The repository is not publicly accessible on GitHub.",
    PUBLIC_BRANCH_NOT_FOUND: "The branch does not exist in the public repository.",
    PROVIDER_RATE_LIMITED: "GitHub request limit reached. Wait before trying again.",
    PROVIDER_PERMISSION_DENIED: "GitHub refused the request.",
    PROVIDER_UNAVAILABLE: "GitHub is temporarily unavailable.",
    PROVIDER_OPERATION_UNSUPPORTED: "This operation is not available for GitHub public.",
    PROVIDER_CREDENTIAL_REQUIRED: "Set up a provider credential first.",
    PROVIDER_SYNC_RESOLUTION_FAILED: "The branch’s commit could not be resolved.",
    PROVIDER_PROJECT_NOT_FOUND: "The provider cannot find the project or the branch: check owner, name and branch (and the token’s permissions).",
    PROVIDER_HOST_INVALID: "The GitHub provider only accepts repositories on github.com: for other hosts use GitLab or GitHub Enterprise.",
    PROVIDER_HOST_NOT_ALLOWED: "The repository’s host is not in the allowed list (PROVIDER_ALLOWED_HOSTS).",
    REPOSITORY_PROVIDER_HOST_MISMATCH: "The chosen provider does not match the URL’s host: for github.com use GitHub, for other hosts GitLab or GitHub Enterprise.",
    REPOSITORY_URL_MISMATCH: "Owner and name must match the path of the URL (for example team/project).",
    CREDENTIAL_KEY_UNAVAILABLE: "The encryption key is not available.",
    WEBHOOK_NOT_REGISTERED: "The webhook is not registered with the provider.",
    WEBHOOK_RECONCILIATION_REQUIRED: "Reconcile the remote state before continuing.",
    CSRF_UNAVAILABLE: "Your session has expired. Sign in again.",
    UNAUTHENTICATED: "Your session has expired. Sign in again.",
  };
  return messages[error.code] ?? `Request not completed (${error.code}).`;
}
