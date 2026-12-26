// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
import {
  Activity, AlertCircle, ArrowDownToLine, ArrowLeft, ArrowRight, Boxes, Check, ChevronRight,
  CircleHelp, Clock3, Code2, Copy, ExternalLink, GitBranch, GitCommitHorizontal,
  Gauge, KeyRound, LoaderCircle, LogOut, Plus, RefreshCw, RotateCcw, Search,
  Settings2, ShieldCheck, Webhook as WebhookIcon, X,
} from "lucide-react";
import {
  createContext, type FormEvent, type PropsWithChildren, type ReactNode, useContext, useEffect, useRef, useState,
} from "react";
import {
  BrowserRouter, Link, Navigate, NavLink, Outlet, Route, Routes, useLocation, useNavigate,
  useParams,
} from "react-router-dom";
import { api, ApiFailure, newIdempotencyKey, safeError } from "./api";
import { IndexTelemetry } from "./IndexTelemetry";
import { indexingNote, shownStatus } from "./jobDisplay";
import { LOCALE } from "./locale";
import type {
  AdminSession, EventRecord, IndexJob, IndexLog, IndexStatus, Job, JobLogEntry, OperationsSummary, Page, Repository, RuntimeSettings,
  ServiceStatus, VersionRecord, Webhook,
} from "./types";

interface SessionContextValue {
  session: AdminSession | null;
  setSession: (session: AdminSession | null) => void;
  loading: boolean;
}

const SessionContext = createContext<SessionContextValue | null>(null);

function SessionProvider({ children }: PropsWithChildren) {
  const [session, setSession] = useState<AdminSession | null>(null);
  const [loading, setLoading] = useState(true);

  useEffect(() => {
    let active = true;
    api.get<AdminSession>("/auth/session")
      .then((value) => { if (active) setSession(value); })
      .catch(() => { if (active) setSession(null); })
      .finally(() => { if (active) setLoading(false); });
    return () => { active = false; };
  }, []);

  return <SessionContext.Provider value={{ session, setSession, loading }}>{children}</SessionContext.Provider>;
}

function useSession() {
  const value = useContext(SessionContext);
  if (!value) throw new Error("Session context is unavailable");
  return value;
}

export default function App() {
  return (
    <BrowserRouter>
      <SessionProvider>
        <Routes>
          <Route path="/login" element={<LoginPage />} />
          <Route path="/bootstrap" element={<BootstrapPage />} />
          <Route element={<RequireSession />}>
            <Route element={<AppShell />}>
              <Route index element={<DashboardPage />} />
              <Route path="repositories" element={<RepositoryListPage />} />
              <Route path="repositories/:id" element={<RepositoryDetailPage />} />
              <Route path="events" element={<EventsPage />} />
              <Route path="jobs" element={<JobsPage />} />
              <Route path="jobs/:id" element={<JobDetailPage />} />
              <Route path="settings" element={<SettingsPage />} />
            </Route>
          </Route>
          <Route path="*" element={<Navigate to="/" replace />} />
        </Routes>
      </SessionProvider>
    </BrowserRouter>
  );
}

function RequireSession() {
  const { session, loading } = useSession();
  const location = useLocation();
  if (loading) return <FullPageLoading />;
  if (!session) return <Navigate to="/login" replace state={{ from: location.pathname }} />;
  return <Outlet />;
}

function FullPageLoading() {
  return <main className="auth-page"><LoaderCircle className="spin" aria-label="Loading" /></main>;
}

function LoginPage() {
  const { session, setSession, loading } = useSession();
  const navigate = useNavigate();
  const location = useLocation();
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState("");

  useEffect(() => {
    if (!loading && session) navigate("/", { replace: true });
    if (new URLSearchParams(location.search).has("ready")) setNotice("Setup complete. Sign in to continue.");
  }, [loading, location.search, navigate, session]);

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    setBusy(true);
    setError("");
    const form = event.currentTarget;
    const values = new FormData(form);
    try {
      const next = await api.post<AdminSession>("/auth/session", {
        username: values.get("username"), password: values.get("password"),
      });
      setSession(next);
      const destination = (location.state as { from?: string } | null)?.from ?? "/";
      navigate(destination.startsWith("/") ? destination : "/", { replace: true });
    } catch (failure) {
      setError(safeError(failure));
    } finally {
      form.reset();
      setBusy(false);
    }
  }

  return (
    <main className="auth-page">
      <div className="auth-brand"><span className="brand-mark"><Code2 size={21} /></span><span>CodeGraph <b>Manager</b></span></div>
      <section className="auth-panel" aria-labelledby="login-title">
        <div className="auth-kicker"><ShieldCheck size={15} /> Administration area</div>
        <h1 id="login-title">Welcome back.</h1>
        <p className="auth-intro">Sign in to manage repositories and updates.</p>
        {notice && <p className="notice" role="status">{notice}</p>}
        {error && <p className="error-banner" role="alert"><AlertCircle size={16} />{error}</p>}
        <form onSubmit={submit} className="form-stack">
          <label>Username<input name="username" autoComplete="username" required maxLength={128} /></label>
          <label>Password<input name="password" type="password" autoComplete="current-password" required /></label>
          <button className="button button-primary button-wide" disabled={busy}>
            {busy ? <LoaderCircle size={16} className="spin" /> : <KeyRound size={16} />} Sign in
          </button>
        </form>
        <p className="auth-foot">First time here? <Link to="/bootstrap">Set up the administrator</Link></p>
      </section>
      <div className="auth-caption">SYNC CONTROL <span /> WORKSPACE HISTORY <span /> SECRET-SAFE BY DESIGN</div>
    </main>
  );
}

function BootstrapPage() {
  const navigate = useNavigate();
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    setBusy(true);
    setError("");
    const form = event.currentTarget;
    const values = new FormData(form);
    const bootstrapToken = String(values.get("bootstrapToken") ?? "");
    try {
      await api.post("/auth/bootstrap", {
        username: values.get("username"), password: values.get("password"),
      }, undefined, { "X-Admin-Bootstrap-Token": bootstrapToken });
      navigate("/login?ready=1", { replace: true });
    } catch (failure) {
      setError(safeError(failure));
    } finally {
      form.reset();
      setBusy(false);
    }
  }

  return (
    <main className="auth-page">
      <div className="auth-brand"><span className="brand-mark"><Code2 size={21} /></span><span>CodeGraph <b>Manager</b></span></div>
      <section className="auth-panel" aria-labelledby="bootstrap-title">
        <div className="auth-kicker"><ShieldCheck size={15} /> Initial setup</div>
        <h1 id="bootstrap-title">Create the admin.</h1>
        <p className="auth-intro">The operator provides the token; it is not saved in the browser.</p>
        {error && <p className="error-banner" role="alert"><AlertCircle size={16} />{error}</p>}
        <form onSubmit={submit} className="form-stack">
          <label>Bootstrap token<input name="bootstrapToken" type="password" autoComplete="off" required /></label>
          <label>Username<input name="username" autoComplete="username" required minLength={3} maxLength={128} /></label>
          <label>Password<input name="password" type="password" autoComplete="new-password" required minLength={12} maxLength={128} /></label>
          <button className="button button-primary button-wide" disabled={busy}>
            {busy ? <LoaderCircle size={16} className="spin" /> : <KeyRound size={16} />} Create account
          </button>
        </form>
        <p className="auth-foot"><Link to="/login">Back to sign in</Link></p>
      </section>
    </main>
  );
}

function AppShell() {
  const { session, setSession } = useSession();
  const navigate = useNavigate();
  const [logoutError, setLogoutError] = useState("");

  async function logout() {
    setLogoutError("");
    try {
      await api.delete("/auth/session");
      api.clearCsrf();
      setSession(null);
      navigate("/login", { replace: true });
    } catch (failure) {
      setLogoutError(safeError(failure));
    }
  }

  const navItems = [
    { to: "/", label: "Overview", icon: Gauge, end: true },
    { to: "/repositories", label: "Repositories", icon: Boxes },
    { to: "/events", label: "Events", icon: Activity },
    { to: "/jobs", label: "Jobs", icon: GitCommitHorizontal },
    { to: "/settings", label: "Settings", icon: Settings2 },
  ];

  return (
    <div className="app-frame">
      <aside className="sidebar" aria-label="Administration menu">
        <Link to="/" className="sidebar-brand" aria-label="CodeGraph Manager, overview">
          <span className="brand-mark"><Code2 size={20} /></span><span>CodeGraph</span>
        </Link>
        <div className="sidebar-label">WORKSPACE</div>
        <nav aria-label="Main navigation">
          {navItems.map(({ to, label, icon: Icon, end }) => (
            <NavLink key={to} to={to} end={end} className={({ isActive }) => `nav-item${isActive ? " active" : ""}`}>
              <Icon size={17} strokeWidth={1.8} /><span>{label}</span>
              {label === "Jobs" && <ChevronRight size={14} className="nav-chevron" />}
            </NavLink>
          ))}
        </nav>
        <div className="sidebar-bottom">
          <div className="sidebar-status"><span className="status-dot status-dot-neutral" /> Manager API <small>secure session</small></div>
          <div className="sidebar-user"><span className="avatar">{session?.username.slice(0, 1).toUpperCase()}</span><span className="user-name">{session?.username}<small>Administrator</small></span>
            <button className="icon-button logout-button" title="Sign out" aria-label="Sign out" onClick={logout}><LogOut size={16} /></button>
          </div>
          {logoutError && <span className="sidebar-error" role="status">{logoutError}</span>}
        </div>
      </aside>
      <div className="main-column">
        <header className="topbar">
          <div className="breadcrumb"><span>CodeGraph</span><ChevronRight size={14} /><strong>Manager</strong></div>
          <div className="topbar-meta"><span className="live-indicator"><i /> Secure API</span><span className="topbar-divider" />
            <span className="topbar-user">{session?.username}</span>
          </div>
        </header>
        <main className="page-content"><Outlet /></main>
        <footer className="page-footer"><span>CodeGraph Manager</span><span>Secure administration session</span></footer>
      </div>
    </div>
  );
}

function DashboardPage() {
  const [summary, setSummary] = useState<OperationsSummary | null>(null);
  const [error, setError] = useState("");
  const [loading, setLoading] = useState(true);
  const [refreshKey, setRefreshKey] = useState(0);

  useEffect(() => {
    let active = true;
    setLoading(true);
    api.get<OperationsSummary>("/operations/summary").then((value) => {
      if (!active) return;
      setSummary(value);
      setError("");
    }).catch((failure: unknown) => { if (active) setError(safeError(failure)); })
      .finally(() => { if (active) setLoading(false); });
    return () => { active = false; };
  }, [refreshKey]);

  const events = summary?.recentEvents ?? [];
  const jobs = summary?.recentJobs ?? [];
  const services = summary?.services ?? null;

  return (
    <>
      <div className="page-heading dashboard-heading">
        <div><div className="eyebrow">CONTROL ROOM <span className="eyebrow-line" /></div><h1>CodeGraph Manager</h1>
          <p className="page-subtitle">Environment status and sync activity.</p></div>
        <button className="button button-secondary" onClick={() => setRefreshKey((value) => value + 1)} disabled={loading}>
          <RefreshCw size={15} className={loading ? "spin" : ""} /> Refresh
        </button>
      </div>
      {error && <ErrorBanner message={error} onRetry={() => setRefreshKey((value) => value + 1)} />}
      <section className="metric-strip" aria-label="Activity summary">
        <Metric label="Repositories" value={summary?.repositoryCount ?? 0} icon={<Boxes size={17} />} note="registered" tone="mint" />
        <Metric label="Synced" value={summary?.syncedRepositoryCount ?? 0} icon={<GitBranch size={17} />} note="with an active version" tone="blue" />
        <Metric label="In progress" value={summary?.activeJobCount ?? 0} icon={<Clock3 size={17} />} note="jobs running or queued" tone="gold" />
        <Metric label="Need attention" value={summary?.failedJobCount ?? 0} icon={<AlertCircle size={17} />} note="failed jobs" tone="coral" />
      </section>
      <section className="service-band" aria-label="Service status">
        <div className="section-kicker">SERVICES <span className="muted-inline">{services ? `updated ${formatDate(services.checkedAt)}` : "status not available"}</span></div>
        <div className="service-grid">
          <ServiceItem label="Manager API" value="healthy" icon={<Activity size={17} />} />
          <ServiceItem label="Database" value={services?.database ?? "unknown"} icon={<Boxes size={17} />} />
          <ServiceItem label="CodeGraph" value={services?.codegraph ?? "unknown"} icon={<Code2 size={17} />} />
          <ServiceItem label="Worker" value={services?.worker ?? "unknown"} icon={<GitCommitHorizontal size={17} />} />
        </div>
      </section>
      <div className="dashboard-columns">
        <section className="content-section">
          <SectionHeading title="Latest events" action={<Link to="/events" className="text-link">All events <ArrowRight size={14} /></Link>} />
          {loading && !events.length ? <LoadingRows /> : events.length ? <EventTable events={events} compact /> : <EmptyState icon={<WebhookIcon size={20} />} title="No events received" detail="Validated webhook events will appear here." />}
        </section>
        <section className="content-section">
          <SectionHeading title="Recent jobs" action={<Link to="/jobs" className="text-link">Open queue <ArrowRight size={14} /></Link>} />
          {loading && !jobs.length ? <LoadingRows /> : jobs.length ? <JobTable jobs={jobs.slice(0, 6)} compact /> : <EmptyState icon={<GitCommitHorizontal size={20} />} title="Queue empty" detail="Syncs will appear here." />}
        </section>
      </div>
    </>
  );
}

function RepositoryListPage() {
  const [refreshKey, setRefreshKey] = useState(0);
  const [repositories, setRepositories] = useState<Repository[]>([]);
  const [nextCursor, setNextCursor] = useState<string | null>(null);
  const [loadingMore, setLoadingMore] = useState(false);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState("");
  const [showCreate, setShowCreate] = useState(false);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    let active = true;
    setLoading(true);
    api.get<Page<Repository>>("/repositories?limit=100").then((page) => {
      if (active) { setRepositories(page.items); setNextCursor(page.nextCursor); setError(""); }
    }).catch((failure: unknown) => { if (active) setError(safeError(failure)); })
      .finally(() => { if (active) setLoading(false); });
    return () => { active = false; };
  }, [refreshKey]);

  async function loadMore() {
    if (!nextCursor || loadingMore) return;
    setLoadingMore(true);
    try {
      const page = await api.get<Page<Repository>>(`/repositories?limit=100&cursor=${encodeURIComponent(nextCursor)}`);
      setRepositories((current) => [...current, ...page.items]);
      setNextCursor(page.nextCursor);
    } catch (failure) { setError(safeError(failure)); }
    finally { setLoadingMore(false); }
  }

  async function createRepository(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    setBusy(true);
    setError("");
    const form = event.currentTarget;
    const values = new FormData(form);
    try {
      await api.post("/repositories", {
        projectName: values.get("projectName"), displayName: values.get("displayName"),
        provider: values.get("provider"), repositoryUrl: values.get("repositoryUrl"),
        owner: values.get("owner"), name: values.get("name"), targetBranch: values.get("targetBranch"),
        enabled: true, automaticUpdateEnabled: values.get("provider") !== "github_public",
      });
      form.reset();
      setShowCreate(false);
      setRefreshKey((value) => value + 1);
    } catch (failure) { setError(safeError(failure)); }
    finally { setBusy(false); }
  }

  return (
    <>
      <PageHeading eyebrow="SOURCES" title="Repositories" subtitle="Configuration, versions and integration status."
        action={<><button className="button button-secondary" onClick={() => setRefreshKey((value) => value + 1)} title="Refresh list"><RefreshCw size={15} /></button><button className="button button-primary" onClick={() => setShowCreate((value) => !value)}><Plus size={16} /> New repository</button></>} />
      {error && <ErrorBanner message={error} />}
      {showCreate && <section className="create-panel"><div className="panel-heading"><div><span className="eyebrow">NEW CONFIGURATION</span><h2>Add a repository</h2></div><button className="icon-button" aria-label="Close form" onClick={() => setShowCreate(false)}><X size={17} /></button></div>
        <form onSubmit={createRepository} className="form-grid">
          <label>Project name<input name="projectName" required maxLength={128} pattern={"[A-Za-z0-9][A-Za-z0-9._\\-]{0,127}"} placeholder="api-service" /></label>
          <label>Display name<input name="displayName" required maxLength={200} placeholder="API service" /></label>
          <label>Provider<select name="provider" defaultValue="github"><option value="github">GitHub</option><option value="github_public">GitHub public</option><option value="gitlab">GitLab</option><option value="github_enterprise">GitHub Enterprise</option></select></label>
          <label>Repository URL<input name="repositoryUrl" type="url" required placeholder="https://github.com/team/project" /></label>
          <label>Owner / group<input name="owner" required maxLength={200} /></label>
          <label>Repository<input name="name" required maxLength={200} /></label>
          <label>Target branch<input name="targetBranch" required maxLength={255} defaultValue="main" /></label>
          <div className="form-actions"><button type="button" className="button button-secondary" onClick={() => setShowCreate(false)}>Cancel</button><button className="button button-primary" disabled={busy}>{busy ? <LoaderCircle size={15} className="spin" /> : <Plus size={15} />} Create repository</button></div>
        </form>
      </section>}
      <section className="content-section unframed-section">
        <div className="table-toolbar"><div className="section-kicker">{counted(repositories.length, "CONFIGURATION")}</div><span className="table-note"><Search size={14} /> All providers</span></div>
        {loading ? <LoadingRows /> : repositories.length ? <div className="table-wrap"><table><thead><tr><th>Repository</th><th>Provider</th><th>Branch</th><th>Version</th><th>Credential</th><th>Status</th><th><span className="sr-only">Open</span></th></tr></thead><tbody>
          {repositories.map((repository) => <tr key={repository.id}>
            <td><Link className="repo-cell" to={`/repositories/${repository.id}`}><span className="repo-avatar">{providerInitial(repository.provider)}</span><span><b>{repository.displayName}</b><small>{repository.projectName}</small></span></Link></td>
            <td><ProviderName provider={repository.provider} /></td><td>{repository.targetBranch ?? <span className="muted">Upload only</span>}</td>
            <td><Sha value={repository.deployedCommitSha} /></td><td><StatusBadge tone={repository.credential.credentialConfigured ? "good" : "neutral"}>{repository.provider === "github_public" ? "Not required" : repository.credential.credentialConfigured ? "Configured" : "Missing"}</StatusBadge></td>
            <td><StatusBadge>{repository.status}</StatusBadge></td><td><Link to={`/repositories/${repository.id}`} className="row-open" aria-label={`Open ${repository.displayName}`}><ChevronRight size={17} /></Link></td>
          </tr>)}
        </tbody></table></div> : <EmptyState icon={<Boxes size={21} />} title="No repositories" detail="Add a source to start following its updates." action={<button className="button button-primary" onClick={() => setShowCreate(true)}><Plus size={15} /> Add repository</button>} />}
        {nextCursor && <LoadMoreButton loading={loadingMore} onClick={() => void loadMore()} />}
      </section>
    </>
  );
}

function RepositoryDetailPage() {
  const { id = "" } = useParams();
  const navigate = useNavigate();
  const [repository, setRepository] = useState<Repository | null>(null);
  const [webhook, setWebhook] = useState<Webhook | null>(null);
  const [versions, setVersions] = useState<VersionRecord[]>([]);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const [busy, setBusy] = useState(false);
  const [secretBusy, setSecretBusy] = useState(false);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [refreshKey, setRefreshKey] = useState(0);
  // a removed repository is a final state of the page, not a retryable error
  const [missing, setMissing] = useState(false);

  useEffect(() => {
    let active = true;
    Promise.all([
      api.get<Repository>(`/repositories/${id}`),
      api.get<Page<Webhook>>("/webhooks?limit=200"),
      api.get<Page<VersionRecord>>(`/repositories/${id}/versions?limit=50`),
    ]).then(([repo, hooks, history]) => {
      if (!active) return;
      setRepository(repo);
      setWebhook(hooks.items.find((item) => item.repositoryId === id) ?? null);
      setVersions(history.items);
      setError("");
    }).catch((failure: unknown) => {
      if (!active) return;
      if (failure instanceof ApiFailure && failure.code === "REPOSITORY_NOT_FOUND") setMissing(true);
      else setError(safeError(failure));
    });
    return () => { active = false; };
  }, [id, refreshKey]);

  async function runAction(action: () => Promise<unknown>, success: string) {
    setBusy(true);
    setError("");
    setNotice("");
    try { await action(); setNotice(success); setRefreshKey((value) => value + 1); }
    catch (failure) { setError(safeError(failure)); }
    finally { setBusy(false); }
  }

  async function saveCredential(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    setSecretBusy(true);
    setError("");
    const form = event.currentTarget;
    const values = new FormData(form);
    try {
      await api.put(`/repositories/${id}/credential`, {
        credentialType: values.get("credentialType"), secret: values.get("secret"),
      });
      setNotice("Credential updated. The value was cleared from the form.");
      setRefreshKey((value) => value + 1);
    } catch (failure) { setError(safeError(failure)); }
    finally { form.reset(); setSecretBusy(false); }
  }

  async function createWebhook() {
    if (!repository) return;
    await runAction(async () => {
      const created = await api.post<Webhook>("/webhooks", { repositoryId: id, provider: repository.provider });
      setWebhook(created);
    }, "Local webhook created.");
  }

  // after the DELETE the page leaves at once (reloading the removed repository answered
  // REPOSITORY_NOT_FOUND); a failed DELETE stays on the page with its error
  async function deleteRepository() {
    setBusy(true);
    setError("");
    try {
      await api.delete(`/repositories/${id}`);
    } catch (failure) {
      setError(safeError(failure));
      setConfirmDelete(false);
      setBusy(false);
      return;
    }
    navigate("/repositories");
  }

  if (missing) return <><PageHeading eyebrow="REPOSITORY" title="Repository not available" /><p className="muted">{safeError(new ApiFailure(404, "REPOSITORY_NOT_FOUND"))} <Link to="/repositories">Back to repositories</Link></p></>;
  if (error && !repository) return <><PageHeading eyebrow="REPOSITORY" title="Details" /><ErrorBanner message={error} onRetry={() => setRefreshKey((value) => value + 1)} /></>;
  if (!repository) return <><PageHeading eyebrow="REPOSITORY" title="Loading" /><LoadingRows /></>;
  const manual = repository.provider === "manual";
  const publicGitHub = repository.provider === "github_public";
  const webhookPath = webhook ? `/webhooks/${webhook.id}` : "";
  const webhookAction = (action: string, success: string) => runAction(() => api.post(`${webhookPath}/${action}`), success);

  return (
    <>
      <div className="detail-back"><Link to="/repositories"><ArrowLeft size={15} /> Repositories</Link><span>/</span><span>{repository.projectName}</span></div>
      <PageHeading eyebrow={providerLabel(repository.provider).toUpperCase()} title={repository.displayName} subtitle={repository.repositoryUrl ?? "Upload-only repository"}
        action={<><button className="button button-secondary" onClick={() => setRefreshKey((value) => value + 1)} title="Refresh"><RefreshCw size={15} /></button>{!manual && <button className="button button-primary" disabled={busy} onClick={() => runAction(
          () => api.post<Job>(`/repositories/${id}/sync`, undefined, newIdempotencyKey()),
          "Sync queued with the branch’s current SHA.",
        )}><GitBranch size={15} /> Sync</button>}</>} />
      {error && <ErrorBanner message={error} />}{notice && <p className="notice" role="status"><Check size={15} />{notice}</p>}
      {publicGitHub && <p className="notice">Authentication not required — public repository. Use Sync to update the code.</p>}
      <section className="detail-summary">
        <SummaryCell label="Target branch" value={repository.targetBranch ?? "Upload only"} icon={<GitBranch size={15} />} />
        <SummaryCell label="Latest version" value={<Sha value={repository.deployedCommitSha} />} icon={<GitCommitHorizontal size={15} />} />
        <SummaryCell label="Repository status" value={<StatusBadge>{repository.status}</StatusBadge>} icon={<Activity size={15} />} />
        <SummaryCell label="Last sync" value={formatDate(repository.lastSynchronizedAt)} icon={<Clock3 size={15} />} />
      </section>
      <div className="detail-grid">
        <section className="content-section">
          <SectionHeading title="Configuration" />
          <dl className="detail-list">
            <DetailRow label="Identifier" value={repository.projectName} />
            <DetailRow label="Provider" value={<ProviderName provider={repository.provider} />} />
            <DetailRow label="Owner / repository" value={repository.owner && repository.name ? `${repository.owner}/${repository.name}` : "Not applicable"} />
            <DetailRow label="Workspace directory" value={<code>{repository.workspaceDirectory}</code>} />
            <DetailRow label="Automatic update" value={repository.automaticUpdateEnabled ? "On" : "Off"} />
            <DetailRow label="Previous SHA" value={<Sha value={repository.previousDeployedCommitSha} />} />
          </dl>
          {!manual && <form className="inline-edit" onSubmit={(event) => {
            event.preventDefault();
            const value = new FormData(event.currentTarget).get("targetBranch");
            void runAction(() => api.patch(`/repositories/${id}`, { targetBranch: value }), "Branch updated.");
          }}><label>Target branch<input name="targetBranch" defaultValue={repository.targetBranch ?? ""} maxLength={255} required /></label><button className="button button-secondary" disabled={busy}>Save</button></form>}
        </section>
        {!manual && !publicGitHub && <section className="content-section">
          <SectionHeading title="Provider credential" />
          <div className="credential-state"><span className={`credential-icon ${repository.credential.credentialConfigured ? "configured" : ""}`}><KeyRound size={17} /></span><span><b>{repository.credential.credentialConfigured ? "Credential configured" : "No credential"}</b><small>{repository.credential.credentialType ?? "The token is encrypted and cannot be read back."}</small></span>{repository.credential.maskedValue && <code>{repository.credential.maskedValue}</code>}</div>
          <form onSubmit={saveCredential} className="credential-form">
            <label>Type<select name="credentialType" defaultValue={repository.provider === "gitlab" ? "GITLAB_PAT" : "GITHUB_PAT"}>
              {repository.provider === "gitlab" ? <><option value="GITLAB_PAT">GitLab personal access token</option><option value="GITLAB_PROJECT_ACCESS_TOKEN">GitLab project access token</option></> : <option value="GITHUB_PAT">GitHub personal access token</option>}
            </select></label>
            <label>New token<input name="secret" type="password" autoComplete="new-password" required maxLength={8192} placeholder="Paste to replace the credential" /></label>
            <button className="button button-primary" disabled={secretBusy}>{secretBusy ? <LoaderCircle size={15} className="spin" /> : <KeyRound size={15} />} Save credential</button>
          </form>
        </section>}
        {!manual && !publicGitHub && <section className="content-section webhook-section">
          <SectionHeading title="Webhook" action={webhook && <StatusBadge tone={webhook.registrationStatus === "NEEDS_RECONCILIATION" ? "warn" : webhook.remoteWebhookId ? "good" : "neutral"}>{webhook?.registrationStatus ?? ""}</StatusBadge>} />
          {!webhook ? <div className="inline-empty"><WebhookIcon size={17} /><span>No webhook configured</span><button className="button button-secondary" disabled={busy || !repository.credential.credentialConfigured} onClick={createWebhook}><Plus size={14} /> Create webhook</button></div> : <>
            <div className="webhook-endpoint"><span>Endpoint</span><code>{webhook.endpointUrl}</code><span className="secret-safe"><ShieldCheck size={14} /> Secret always hidden</span></div>
            <div className="button-row">
              {!webhook.remoteWebhookId && <button className="button button-primary" disabled={busy || !repository.credential.credentialConfigured} onClick={() => void webhookAction("register", "Webhook registration complete.")}><WebhookIcon size={15} /> Register</button>}
              {webhook.remoteWebhookId && <>
                <button className="button button-secondary" disabled={busy} onClick={() => void webhookAction("test", "Check complete.")}><Activity size={15} /> Check</button>
                <button className="button button-secondary" disabled={busy} onClick={() => void webhookAction("rotate-secret", "Secret rotated. The value is not shown.")}><RotateCcw size={15} /> Rotate secret</button>
                <button className="button button-danger-quiet" disabled={busy} onClick={() => void webhookAction("unregister", "Webhook removed from the provider.")}><X size={15} /> Remove from provider</button>
              </>}
              {webhook.registrationStatus === "NEEDS_RECONCILIATION" && <button className="button button-secondary" disabled={busy} onClick={() => void webhookAction("reconcile", "Remote state reconciled.")}>Reconcile</button>}
            </div>
          </>}
        </section>}
        <section className="content-section history-section">
          <SectionHeading title="Version history" action={<span className="section-count">{counted(versions.length, "VERSION")}</span>} />
          {versions.length ? <div className="version-list">{versions.map((version, index) => <div className="version-row" key={version.id}>
            <span className={`version-node ${index === 0 ? "current" : ""}`}><GitCommitHorizontal size={14} /></span>
            <div className="version-info"><b>{version.source === "MANUAL_UPLOAD" ? "Manual upload" : version.source}</b><small>{formatDate(version.publishedAt)}</small></div>
            <Sha value={version.commitSha} /><span className="version-index">#{versions.length - index}</span>
            {version.commitSha && repository.provider !== "manual" && <button className="button button-secondary"
              disabled={busy || !repository.enabled} onClick={() => {
                if (window.confirm(`Restore commit ${version.commitSha}? A new job will be created.`)) {
                  void runAction(() => api.post<Job>(`/repositories/${id}/rollback`, { versionId: version.id }, newIdempotencyKey()), "Rollback queued.");
                }
              }}>Restore</button>}
          </div>)}</div> : <EmptyState icon={<GitCommitHorizontal size={20} />} title="No published version" detail="The history starts with the first workspace update." />}
        </section>
      </div>
      <IndexPanel key={id} repositoryId={id} />
      <div className="danger-zone"><div><b>Repository removal</b><small>Turns off updates and hides the configuration.</small></div><button className="button button-danger-quiet" onClick={() => setConfirmDelete(true)}>Remove repository</button></div>
      <ConfirmDialog open={confirmDelete} title="Remove the repository?" message={`The configuration “${repository.displayName}” will be turned off.`} onCancel={() => setConfirmDelete(false)} onConfirm={() => void deleteRepository()} busy={busy} />
    </>
  );
}

function EventsPage() {
  const [provider, setProvider] = useState("");
  const [refreshKey, setRefreshKey] = useState(0);
  const [events, setEvents] = useState<EventRecord[]>([]);
  const [nextCursor, setNextCursor] = useState<string | null>(null);
  const [loadingMore, setLoadingMore] = useState(false);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState("");
  useEffect(() => {
    let active = true;
    setLoading(true);
    const query = new URLSearchParams({ limit: "100" });
    if (provider) query.set("provider", provider);
    setNextCursor(null);
    api.get<Page<EventRecord>>(`/events?${query}`)
      .then((page) => { if (active) { setEvents(page.items); setNextCursor(page.nextCursor); setError(""); } })
      .catch((failure: unknown) => { if (active) setError(safeError(failure)); })
      .finally(() => { if (active) setLoading(false); });
    return () => { active = false; };
  }, [provider, refreshKey]);

  async function loadMore() {
    if (!nextCursor || loadingMore) return;
    setLoadingMore(true);
    const query = new URLSearchParams({ limit: "100", cursor: nextCursor });
    if (provider) query.set("provider", provider);
    try {
      const page = await api.get<Page<EventRecord>>(`/events?${query}`);
      setEvents((current) => [...current, ...page.items]);
      setNextCursor(page.nextCursor);
    } catch (failure) { setError(safeError(failure)); }
    finally { setLoadingMore(false); }
  }
  return <>
    <PageHeading eyebrow="PROVIDER INPUT" title="Webhook events" subtitle="Normalised deliveries. Original payloads and headers are not exposed."
      action={<button className="button button-secondary" onClick={() => setRefreshKey((value) => value + 1)} title="Refresh"><RefreshCw size={15} /></button>} />
    {error && <ErrorBanner message={error} />}
    <section className="content-section unframed-section">
      <div className="table-toolbar"><div className="section-kicker">{counted(events.length, "RECENT EVENT")}</div><label className="filter-select">Provider<select value={provider} onChange={(event) => setProvider(event.target.value)}><option value="">All</option><option value="github">GitHub</option><option value="github_public">GitHub public</option><option value="gitlab">GitLab</option></select></label></div>
      {loading ? <LoadingRows /> : events.length ? <EventTable events={events} /> : <EmptyState icon={<WebhookIcon size={20} />} title="No events" detail="Incoming events appear when a provider sends a delivery." />}
      {nextCursor && <LoadMoreButton loading={loadingMore} onClick={() => void loadMore()} />}
    </section>
  </>;
}

function JobsPage() {
  const [status, setStatus] = useState("");
  const [refreshKey, setRefreshKey] = useState(0);
  const [jobs, setJobs] = useState<Job[]>([]);
  const [nextCursor, setNextCursor] = useState<string | null>(null);
  const [loadingMore, setLoadingMore] = useState(false);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState("");
  useEffect(() => {
    let active = true;
    setLoading(true);
    const query = new URLSearchParams({ limit: "100" });
    if (status) query.set("status", status);
    setNextCursor(null);
    api.get<Page<Job>>(`/jobs?${query}`)
      .then((page) => { if (active) { setJobs(page.items); setNextCursor(page.nextCursor); setError(""); } })
      .catch((failure: unknown) => { if (active) setError(safeError(failure)); })
      .finally(() => { if (active) setLoading(false); });
    return () => { active = false; };
  }, [status, refreshKey]);

  async function loadMore() {
    if (!nextCursor || loadingMore) return;
    setLoadingMore(true);
    const query = new URLSearchParams({ limit: "100", cursor: nextCursor });
    if (status) query.set("status", status);
    try {
      const page = await api.get<Page<Job>>(`/jobs?${query}`);
      setJobs((current) => [...current, ...page.items]);
      setNextCursor(page.nextCursor);
    } catch (failure) { setError(safeError(failure)); }
    finally { setLoadingMore(false); }
  }
  return <>
    <PageHeading eyebrow="PERSISTENT QUEUE" title="Jobs" subtitle="Workspace publication status and reindex requests."
      action={<button className="button button-secondary" onClick={() => setRefreshKey((value) => value + 1)} title="Refresh"><RefreshCw size={15} /></button>} />
    {error && <ErrorBanner message={error} />}
    <section className="content-section unframed-section">
      <div className="table-toolbar"><div className="section-kicker">{counted(jobs.length, "JOB")}</div><label className="filter-select">Status<select value={status} onChange={(event) => setStatus(event.target.value)}><option value="">All</option><option>QUEUED</option><option>RUNNING</option><option>REINDEX_REQUESTED</option><option>SUCCESS</option><option>FAILED</option><option>WAITING_RETRY</option></select></label></div>
      {loading ? <LoadingRows /> : jobs.length ? <JobTable jobs={jobs} /> : <EmptyState icon={<GitCommitHorizontal size={20} />} title="No jobs" detail="The queue is empty for the selected filter." />}
      {nextCursor && <LoadMoreButton loading={loadingMore} onClick={() => void loadMore()} />}
    </section>
  </>;
}

function JobDetailPage() {
  const { id = "" } = useParams();
  const [job, setJob] = useState<Job | null>(null);
  const [timeline, setTimeline] = useState<JobLogEntry[]>([]);
  const [nextLogCursor, setNextLogCursor] = useState<string | null>(null);
  const [loadingMoreLogs, setLoadingMoreLogs] = useState(false);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [refreshKey, setRefreshKey] = useState(0);
  useEffect(() => {
    let active = true;
    Promise.all([api.get<Job>(`/jobs/${id}`), api.get<Page<JobLogEntry>>(`/jobs/${id}/logs?limit=100`)]).then(([detail, logs]) => {
      if (active) { setJob(detail); setTimeline(logs.items); setNextLogCursor(logs.nextCursor); setError(""); }
    }).catch((failure: unknown) => { if (active) setError(safeError(failure)); });
    return () => { active = false; };
  }, [id, refreshKey]);

  async function loadMoreLogs() {
    if (!nextLogCursor || loadingMoreLogs) return;
    setLoadingMoreLogs(true);
    const query = new URLSearchParams({ limit: "100", cursor: nextLogCursor });
    try {
      const page = await api.get<Page<JobLogEntry>>(`/jobs/${id}/logs?${query}`);
      setTimeline((current) => [...current, ...page.items]);
      setNextLogCursor(page.nextCursor);
    } catch (failure) { setError(safeError(failure)); }
    finally { setLoadingMoreLogs(false); }
  }
  async function retry() {
    if (!job) return;
    setBusy(true);
    setError("");
    try {
      await api.post<Job>(`/jobs/${id}/retry`, undefined, newIdempotencyKey());
      setRefreshKey((value) => value + 1);
    } catch (failure) { setError(safeError(failure)); }
    finally { setBusy(false); }
  }
  if (!job) return <>{error && <ErrorBanner message={error} />}<PageHeading eyebrow="JOB" title="Job details" /><LoadingRows /></>;
  const retryable = job.status === "FAILED" && job.source !== "MANUAL_UPLOAD" && Boolean(job.requestedCommitSha);
  return <>
    <div className="detail-back"><Link to="/jobs"><ArrowLeft size={15} /> Job queue</Link><span>/</span><span>{job.id.slice(0, 8)}</span></div>
    <PageHeading eyebrow={job.source.replaceAll("_", " ")} title="Job details" subtitle={`Queued ${formatDate(job.queuedAt)}`}
      action={<><button className="button button-secondary" title="Refresh" onClick={() => setRefreshKey((value) => value + 1)}><RefreshCw size={15} /></button>{retryable && <button className="button button-primary" disabled={busy} onClick={() => void retry()}>{busy ? <LoaderCircle size={15} className="spin" /> : <RotateCcw size={15} />} Retry</button>}</>} />
    {error && <ErrorBanner message={error} />}
    <section className="detail-summary job-summary">
      <SummaryCell label="Status" value={<StatusBadge>{shownStatus(job)}</StatusBadge>} icon={<Activity size={15} />} />
      <SummaryCell label="Attempts" value={`${job.attempt} / ${job.maxAttempts}`} icon={<RotateCcw size={15} />} />
      <SummaryCell label="Requested SHA" value={<Sha value={job.requestedCommitSha} />} icon={<GitCommitHorizontal size={15} />} />
      <SummaryCell label="Worker" value={job.worker ?? "Waiting"} icon={<Boxes size={15} />} />
    </section>
    {indexingNote(job) && <p className="notice">{job.indexing?.state === "indexed" ? <Check size={15} /> : job.indexing?.state === "indexing" ? <LoaderCircle size={15} className="spin" /> : <Activity size={15} />} {indexingNote(job)}{job.indexing?.indexJobId && job.repositoryId && <> <Link to={`/repositories/${job.repositoryId}`} className="text-link">Indexing</Link></>}</p>}
    <div className="detail-grid job-detail-grid">
      <section className="content-section"><SectionHeading title="Status history" /><div className="timeline">
        {timeline.map((entry, index) => <div className="timeline-entry" key={`${entry.event}-${index}`}><span className={`timeline-dot ${entry.level === "ERROR" ? "failed" : ""}`} /><div className="timeline-copy"><b>{timelineLabel(entry)}</b><small>{formatDate(entry.timestamp)} · {entry.correlationId}</small>{entry.errorCode && <code className="error-code">{entry.errorCode}</code>}</div></div>)}
      </div>{nextLogCursor && <LoadMoreButton loading={loadingMoreLogs} onClick={() => void loadMoreLogs()} />}</section>
      <section className="content-section"><SectionHeading title="Summary" /><dl className="detail-list">
        <DetailRow label="Job ID" value={<code>{job.id}</code>} /><DetailRow label="Repository" value={job.repositoryId ? <Link to={`/repositories/${job.repositoryId}`} className="text-link">Open repository <ExternalLink size={13} /></Link> : "Not available"} />
        <DetailRow label="Previous commit" value={<Sha value={job.previousCommitSha} />} /><DetailRow label="Deployed commit" value={<Sha value={job.deployedCommitSha} />} />
        <DetailRow label="Duration" value={job.durationSeconds == null ? "—" : `${job.durationSeconds.toFixed(1)} s`} />
        {job.errorMessage && <DetailRow label="Diagnostics" value={<span className="safe-diagnostic">{job.errorMessage}</span>} />}
      </dl></section>
    </div>
    {job.repositoryId && <IndexPanel key={job.repositoryId} repositoryId={job.repositoryId} />}
  </>;
}

const INDEX_ERROR_EXPLANATIONS: Record<string, string> = {
  INDEX_NO_PUBLISHED_VERSION: "No published version to index: sync the repository or upload an archive, then repeat the operation.",
  INDEX_WORKER_FAILED: "Internal error of the manager, not of the MCP service: the operation is retried automatically.",
  INDEX_WORKER_FAILED_PERMANENT: "Internal error of the manager, not of the MCP service, that a new attempt would not solve: see the worker log for this operation.",
  INDEX_BUILDER_INTERRUPTED: "The builder restarted during the operation (crash or out of memory), with no new publication: at most 3 automatic attempts are made, then a new publication or a manual rebuild is needed.",
};

function IndexPanel({ repositoryId }: { repositoryId: string }) {
  const [status, setStatus] = useState<IndexStatus | null>(null);
  const [jobs, setJobs] = useState<IndexJob[]>([]);
  const [nextJobCursor, setNextJobCursor] = useState<string | null>(null);
  const [selected, setSelected] = useState<IndexJob | null>(null);
  const [logs, setLogs] = useState<IndexLog[]>([]);
  const [nextLogCursor, setNextLogCursor] = useState<string | null>(null);
  const [confirmation, setConfirmation] = useState<IndexJob["mode"] | null>(null);
  // A rebuild reuses the verified embeddings unless this box is ticked
  const [recompute, setRecompute] = useState(false);
  useEffect(() => { setRecompute(false); }, [confirmation]);
  const [loading, setLoading] = useState(false);
  const [logsLoading, setLogsLoading] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const requestGeneration = useRef(0);
  const logGeneration = useRef(0);
  const mounted = useRef(true);
  const submitting = useRef(false);
  const pending = useRef<{ mode: IndexJob["mode"]; recompute: boolean; key: string } | null>(null);

  async function refresh(cursor?: string) {
    const generation = ++requestGeneration.current;
    setLoading(true);
    setError("");
    const query = new URLSearchParams({ limit: "50", ...(cursor ? { cursor } : {}) });
    try {
      const observed = await api.get<IndexStatus>(`/repositories/${repositoryId}/index-status`);
      const page = await api.get<Page<IndexJob>>(`${observed.runtimeState ? `/repositories/${repositoryId}/index-jobs` : "/index-jobs"}?${query}`);
      if (!mounted.current || generation !== requestGeneration.current) return;
      setStatus(observed);
      setJobs((current) => cursor ? [...current, ...page.items.filter((item) => !current.some((old) => old.id === item.id))] : page.items);
      setNextJobCursor(page.nextCursor);
    } catch (failure) {
      if (mounted.current && generation === requestGeneration.current) setError(safeError(failure));
    } finally {
      if (mounted.current && generation === requestGeneration.current) setLoading(false);
    }
  }

  useEffect(() => {
    mounted.current = true;
    void refresh();
    return () => { mounted.current = false; requestGeneration.current++; logGeneration.current++; };
  }, [repositoryId]);

  async function openJob(job: IndexJob, cursor?: string) {
    const generation = ++logGeneration.current;
    setSelected(job);
    setLogsLoading(true);
    if (!cursor) { setLogs([]); setNextLogCursor(null); }
    const query = new URLSearchParams({ limit: "100", ...(cursor ? { cursor } : {}) });
    try {
      const [detail, page] = await Promise.all([
        api.get<IndexJob>(`/index-jobs/${job.id}`), api.get<Page<IndexLog>>(`/index-jobs/${job.id}/logs?${query}`),
      ]);
      if (!mounted.current || generation !== logGeneration.current) return;
      setSelected(detail);
      setLogs((current) => cursor ? [...current, ...page.items.filter((item) => !current.some((old) => old.sequence === item.sequence))] : page.items);
      setNextLogCursor(page.nextCursor);
    } catch (failure) {
      if (mounted.current && generation === logGeneration.current) setError(safeError(failure));
    } finally {
      if (mounted.current && generation === logGeneration.current) setLogsLoading(false);
    }
  }

  async function createJob() {
    if (!confirmation || submitting.current) return;
    const mode = confirmation;
    const recomputeEmbeddings = mode === "rebuild" && recompute;
    submitting.current = true;
    setBusy(true);
    setError("");
    if (!pending.current || pending.current.mode !== mode || pending.current.recompute !== recomputeEmbeddings) pending.current = { mode, recompute: recomputeEmbeddings, key: newIdempotencyKey() };
    const flag = recomputeEmbeddings ? { recomputeEmbeddings: true } : {};
    try {
      const created = await api.post<IndexJob>(status?.runtimeState ? `/repositories/${repositoryId}/index-jobs` : "/index-jobs", status?.runtimeState ? { mode, ...flag } : { mode, scope: "global", ...flag }, pending.current.key);
      pending.current = null;
      if (!mounted.current) return;
      setConfirmation(null);
      setJobs((current) => [created, ...current.filter((item) => item.id !== created.id)]);
      void openJob(created);
    } catch (failure) {
      if (mounted.current) setError(safeError(failure));
    } finally {
      submitting.current = false;
      if (mounted.current) setBusy(false);
    }
  }

  const activeJob = jobs.find((job) => ["RUNNING", "RECONCILING", "QUEUED"].includes(job.status));
  // a repository runtime can only index a published version; the API rejects the request anyway.
  const unpublished = Boolean(status?.runtimeState) && status?.published === null;
  const statusLabel = loading && !status ? "Checking" : status ? ({ aligned: "Up to date", stale: "Stale", unknown: "Cannot be verified", unavailable: "Service not available" }[status.status] ?? "Cannot be verified") : "Not verified";
  const phaseLabel = (value?: string) => value === "complete" ? "Complete" : value === "not_required" ? "Not required" : value === "failed" ? "Failed" : "Not verified";
  return <section className="content-section index-section" aria-label="Index">
    <SectionHeading title="Index" action={<button className="button button-secondary" title="Refresh index check and jobs" aria-label="Refresh index check and jobs" disabled={loading} onClick={() => void refresh()}><RefreshCw size={15} className={loading ? "spin" : ""} /></button>} />
    {error && <ErrorBanner message={error} />}
    <div className="index-observation">
      {status?.runtimeState && status.runtimeState !== "active" && <span role="status">Repository engine not available: {status.runtimeState}</span>}
      {status?.queryAvailable !== undefined && <span role="status">Index can be queried: {status.queryAvailable ? "Yes" : "No"}</span>}
      {status?.queryGeneration && <span>Served generation: {status.queryGeneration.servedGeneration?.slice(0, 8) ?? "Not available"} · Target {status.queryGeneration.servedTargetRevision ?? "Cannot be verified"}</span>}
      {status?.runtimeState && <span>Runtime: {status.runtimeState} · Latest target {status.latest?.targetRevision ?? "Not available"} · Model {status.served?.modelProfile ?? "Not available"}</span>}
      {status?.queryGeneration && <span>Current target: {status.queryGeneration.latestTargetRevision ?? "Cannot be verified"} · Served index status: {{ aligned: "Up to date", stale: "Stale", unknown: "Cannot be verified" }[status.queryGeneration.freshness]}</span>}
      <StatusBadge tone={status?.status === "aligned" ? "good" : status?.status === "stale" ? "warn" : "neutral"}>{statusLabel}</StatusBadge>
      <span>Checked: {status ? formatDate(status.observedAt) : "Not available"}</span>
      <span>Generation: {status?.indexed?.indexGeneration ?? "Not available"}</span>
      <span>Rebuild verified: {status?.rebuildVerified ? "Yes" : "No"}</span>
    </div>
    <dl className="detail-list index-provenance">
      <DetailRow label="Published commit" value={<Sha value={status?.published?.commitSha ?? null} />} />
      <DetailRow label="Indexed commit" value={<Sha value={status?.indexed?.commitSha ?? null} />} />
      <DetailRow label="Active publication" value={status?.published?.generation ?? "Not available"} />
      <DetailRow label="Indexed publication" value={status?.indexed?.publishGeneration ?? "Not available"} />
      <DetailRow label="Indexed on" value={status?.indexed?.indexedAt ? formatDate(status.indexed.indexedAt) : "Not available"} />
      <DetailRow label="Indexed files" value={status?.indexed?.fileCount ?? "Not available"} />
      <DetailRow label="Engine version" value={status?.engine?.version ?? "Not available"} />
      <DetailRow label="Engine revision" value={<Sha value={status?.engine?.revision ?? null} />} />
      <DetailRow label="Engine sources" value={<Sha value={status?.engine?.sourceRevision ?? null} />} />
    </dl>
    <div className="button-row index-actions">
      <button className="button button-secondary" disabled={loading || busy || Boolean(activeJob) || Boolean(status?.runtimeState && status.runtimeState !== "active") || !status || unpublished} onClick={() => setConfirmation("incremental")}><RefreshCw size={15} /> {status?.runtimeState ? "Reindex repository" : "Reindex all"}</button>
      <button className="button button-primary" disabled={loading || busy || Boolean(activeJob) || Boolean(status?.runtimeState && status.runtimeState !== "active") || !status || unpublished} onClick={() => setConfirmation("rebuild")}><RotateCcw size={15} /> {status?.runtimeState ? "Rebuild repository" : "Rebuild all"}</button>
      {unpublished && !activeJob && <span role="status">No published version: sync the repository or upload an archive before reindexing it.</span>}
      {activeJob && <span role="status">Indexing in progress: <StatusBadge>{activeJob.status}</StatusBadge> · New manual requests are blocked</span>}
    </div>
    <IndexTelemetry repositoryId={status?.runtimeState ? repositoryId : undefined} job={selected ?? activeJob ?? null} onJobs={(latest) => {
      setJobs((current) => [...latest, ...current.filter((item) => !latest.some((fresh) => fresh.id === item.id))]);
      setSelected((current) => current ? latest.find((item) => item.id === current.id) ?? current : current);
    }} onJob={(job) => {
      setSelected((current) => current?.id === job.id ? job : current);
      setJobs((current) => current.map((item) => item.id === job.id ? job : item));
    }} />
    <SectionHeading title={status?.runtimeState ? "Repository index jobs" : "Global index jobs"} />
    {jobs.length ? <div className="index-job-list">{jobs.map((job) => <button className={`index-job-row ${selected?.id === job.id ? "selected" : ""}`} key={job.id} onClick={() => void openJob(job)}>
      <span>{job.mode === "rebuild" ? (job.recomputeEmbeddings ? "Rebuild · embeddings from scratch" : "Rebuild") : "Reindex"} · {job.origin === "automatic" ? "Automatic" : "Manual"}<small>{formatDate(job.queuedAt)}</small></span><code>{job.id.slice(0, 8)}</code><StatusBadge>{job.status === "SUPERSEDED" ? "No longer needed" : job.status}</StatusBadge><ChevronRight size={15} />
    </button>)}</div> : <p className="index-empty">No index jobs</p>}
    {nextJobCursor && <LoadMoreButton loading={loading} onClick={() => void refresh(nextJobCursor)} />}
    {selected && <div className="index-job-detail">
      <SectionHeading title="Index job details" action={<button className="button button-secondary" title="Refresh index details and logs" aria-label="Refresh index details and logs" disabled={logsLoading} onClick={() => void openJob(selected)}><RefreshCw size={15} /></button>} />
      <p>Origin: {selected.origin === "automatic" ? "Automatic" : "Manual"}{selected.targetRevision != null && ` · Target ${selected.targetRevision}`}</p>
      {selected.status === "SUPERSEDED" && <p role="status">No longer needed: the target was already indexed or replaced by a new publication.</p>}
      {selected.errorCode && INDEX_ERROR_EXPLANATIONS[selected.errorCode] && <p role="status">{INDEX_ERROR_EXPLANATIONS[selected.errorCode]}</p>}
      {selected.errorCode === "INDEX_INTERRUPTED_BY_PUBLICATION" && <p role="status">Manual operation interrupted by a publication. Start a new reindex or rebuild to repeat it on the updated content.</p>}
      <dl className="detail-list"><DetailRow label="Operation" value={<code>{selected.operationId}</code>} /><DetailRow label="Scope" value={selected.scope === "repository" ? "Selected repository" : "All repositories"} /><DetailRow label="Status" value={<StatusBadge>{selected.status}</StatusBadge>} /><DetailRow label="Attempt" value={selected.attempt} /><DetailRow label="Model" value={selected.ack?.model ?? "Not verified"} /><DetailRow label="Completed generation" value={selected.ack?.generation ?? "Not verified"} /></dl>
      <div className="index-phases"><span>Graph<b>{phaseLabel(selected.ack?.graph)}</b></span><span>Embedding<b>{phaseLabel(selected.ack?.embedding)}</b></span><span>Persistence<b>{phaseLabel(selected.ack?.persistence)}</b></span></div>
      {selected.errorCode === "INDEX_MCP_TIMEOUT" && selected.status === "RECONCILING" ? <>
        <p role="status">Waiting for final confirmation. The outcome keeps being checked automatically; see the up-to-date progress above.</p>
        <details><summary>Technical details</summary><code>{selected.errorCode}</code></details>
      </> : selected.errorCode && <p className="error-code">{selected.errorCode}</p>}
      {selected.ack && <ul className="index-snapshots">{selected.ack.snapshots.map((snapshot) => <li key={snapshot.repositoryId}><code>{snapshot.repositoryId}</code><span>Version {snapshot.publishGeneration}</span><Sha value={snapshot.commitSha} /></li>)}</ul>}
      <h3 className="index-log-heading">Durable logs</h3>
      {logsLoading && !logs.length ? <LoadingRows /> : logs.length ? <ol className="index-log-list">{logs.map((entry) => <li key={entry.sequence}><span>#{entry.sequence} · {formatDate(entry.timestamp)}</span><b>{entry.phase} · {entry.event}</b>{entry.code === "INDEX_MCP_TIMEOUT" ? <details><summary>Response wait over the limit</summary><code>{entry.code}</code></details> : <code>{entry.code}</code>}<span>{Object.entries(entry.counts).map(([key, value]) => `${key}: ${value}`).join(" · ")}</span></li>)}</ol> : <p className="index-empty">No events available</p>}
      {nextLogCursor && <LoadMoreButton loading={logsLoading} onClick={() => void openJob(selected, nextLogCursor)} />}
    </div>}
    <ConfirmDialog open={confirmation !== null} title={status?.runtimeState ? (confirmation === "rebuild" ? "Rebuild the repository’s index?" : "Reindex the repository?") : (confirmation === "rebuild" ? "Rebuild all indexes?" : "Reindex all repositories?")}
      message={status?.runtimeState ? "The operation affects only the selected repository." : "The operation affects all published repositories, not only the selected one."}
      confirmLabel={status?.runtimeState ? (confirmation === "rebuild" ? "Start repository rebuild" : "Start repository reindex") : (confirmation === "rebuild" ? "Start rebuild of all" : "Start reindex of all")}
      onCancel={() => { if (!busy) setConfirmation(null); }} onConfirm={() => void createJob()} busy={busy}>
      {confirmation === "rebuild" && <label className="confirm-option"><input type="checkbox" checked={recompute} disabled={busy} onChange={(event) => setRecompute(event.target.checked)} />
        <span><b>Also recompute the embeddings from scratch</b><small>A rebuild normally reuses the vectors already computed and verified for the same text and model, and is much faster. Tick this only if you suspect wrong vectors: recomputing everything can take hours.</small></span></label>}
    </ConfirmDialog>
  </section>;
}

function SettingsPage() {
  const [settings, setSettings] = useState<RuntimeSettings | null>(null);
  const [services, setServices] = useState<ServiceStatus | null>(null);
  const [error, setError] = useState("");
  const [refreshKey, setRefreshKey] = useState(0);
  useEffect(() => {
    let active = true;
    Promise.all([api.get<RuntimeSettings>("/settings"), api.get<ServiceStatus>("/operations/status")]).then(([values, status]) => {
      if (active) { setSettings(values); setServices(status); setError(""); }
    }).catch((failure: unknown) => { if (active) setError(safeError(failure)); });
    return () => { active = false; };
  }, [refreshKey]);
  return <>
    <PageHeading eyebrow="RUNTIME CONFIGURATION" title="Settings" subtitle="Effective non-sensitive values and service availability."
      action={<button className="button button-secondary" onClick={() => setRefreshKey((value) => value + 1)} title="Refresh"><RefreshCw size={15} /></button>} />
    {error && <ErrorBanner message={error} />}
    <div className="settings-layout">
      <section className="content-section" aria-label="Manual upload limits"><SectionHeading title="Manual upload limits" /><dl className="detail-list settings-list">
        <DetailRow label="Maximum archive size" value={settings ? formatMegabytes(settings.maxUploadSizeMb) : "—"} />
        <DetailRow label="Maximum extracted size" value={settings ? formatMegabytes(settings.maxExtractedSizeMb) : "—"} />
        <DetailRow label="Maximum extracted files" value={settings ? formatCount(settings.maxExtractedFiles) : "—"} />
      </dl><p className="settings-hint">They apply only to manually uploaded archives, during extraction.</p></section>
      <section className="content-section" aria-label="Published workspace limits"><SectionHeading title="Published workspace limits" /><dl className="detail-list settings-list">
        <DetailRow label="Maximum workspace size" value={settings ? formatMegabytes(settings.workspaceMaxSizeMb) : "—"} />
        <DetailRow label="Maximum workspace files" value={settings ? formatCount(settings.workspaceMaxFiles) : "—"} />
      </dl><p className="settings-hint">They apply to every publication, from a Git sync or an upload; over the limit the job fails with <code>WORKSPACE_LIMIT_EXCEEDED</code> and is not retried.</p>
        {settings && (settings.maxExtractedSizeMb > settings.workspaceMaxSizeMb || settings.maxExtractedFiles > settings.workspaceMaxFiles) && <p role="status" className="settings-warning">An archive within the upload limits can exceed those of the workspace and fail at publication.</p>}
      </section>
      <section className="content-section" aria-label="Retries and webhooks"><SectionHeading title="Retries and webhooks" /><dl className="detail-list settings-list">
        <DetailRow label="Maximum attempts" value={settings?.maxAttempts ?? "—"} />
        <DetailRow label="Retry backoff" value={settings ? settings.retryDelaysSeconds.map((seconds) => `${seconds}s`).join(" · ") : "—"} />
        <DetailRow label="Webhook rate limit" value={settings ? `${settings.webhookRateLimitPerMinute} requests/min` : "—"} />
      </dl></section>
      <section className="content-section"><SectionHeading title="Services" /><div className="settings-services">
        <ServiceItem label="Database" value={services?.database ?? "unknown"} icon={<Boxes size={16} />} />
        <ServiceItem label="CodeGraph" value={services?.codegraph ?? "unknown"} icon={<Code2 size={16} />} />
        <ServiceItem label="Worker" value={services?.worker ?? "unknown"} icon={<GitCommitHorizontal size={16} />} />
      </div></section>
      <aside className="settings-note" aria-label="Note on the settings"><CircleHelp size={17} /><p>These values reflect the runtime environment. Changing settings permanently is not available in this version.</p></aside>
    </div>
  </>;
}

const countFormat = new Intl.NumberFormat(LOCALE);

function counted(count: number, noun: string) {
  return `${count} ${noun}${count === 1 ? "" : "S"}`;
}

function formatCount(value: number) {
  return countFormat.format(value);
}

function formatMegabytes(value: number) {
  return `${countFormat.format(value)} MB`;
}

function PageHeading({ eyebrow, title, subtitle, action }: { eyebrow: string; title: string; subtitle?: string; action?: React.ReactNode }) {
  return <div className="page-heading"><div><div className="eyebrow">{eyebrow} <span className="eyebrow-line" /></div><h1>{title}</h1>{subtitle && <p className="page-subtitle">{subtitle}</p>}</div>{action && <div className="heading-actions">{action}</div>}</div>;
}

function SectionHeading({ title, action }: { title: string; action?: React.ReactNode }) {
  return <div className="section-heading"><h2>{title}</h2>{action}</div>;
}

function Metric({ label, value, icon, note, tone }: { label: string; value: number; icon: React.ReactNode; note: string; tone: string }) {
  return <div className={`metric metric-${tone}`}><div className="metric-top"><span>{label}</span><span className="metric-icon">{icon}</span></div><strong>{value}</strong><small>{note}</small></div>;
}

function ServiceItem({ label, value, icon }: { label: string; value: string; icon: React.ReactNode }) {
  const normalized = value.toLowerCase().replaceAll(" ", "-");
  return <div className="service-item"><span className="service-icon">{icon}</span><span className="service-copy"><b>{label}</b><small><i className={`status-dot status-${normalized}`} />{value}</small></span></div>;
}

function SummaryCell({ label, value, icon }: { label: string; value: React.ReactNode; icon: React.ReactNode }) {
  return <div className="summary-cell"><span className="summary-icon">{icon}</span><span className="summary-copy"><small>{label}</small><b>{value}</b></span></div>;
}

function DetailRow({ label, value }: { label: string; value: React.ReactNode }) {
  return <div className="detail-row"><dt>{label}</dt><dd>{value}</dd></div>;
}

function ProviderName({ provider }: { provider: string }) {
  if (provider === "github" || provider === "github_enterprise" || provider === "github_public") return <span className="provider-label"><Code2 size={15} />{providerLabel(provider)}</span>;
  if (provider === "gitlab") return <span className="provider-label"><GitBranch size={15} />GitLab</span>;
  return <span className="provider-label"><ArrowDownToLine size={15} />Manual</span>;
}

function providerLabel(provider: string) {
  return provider === "github_public" ? "GitHub public" : provider === "github" ? "GitHub" : provider === "gitlab" ? "GitLab" : provider === "github_enterprise" ? "GitHub Enterprise" : "Manual";
}

function providerInitial(provider: string) {
  return provider === "gitlab" ? "GL" : provider === "manual" ? "UP" : "GH";
}

function StatusBadge({ children, tone = "neutral" }: PropsWithChildren<{ tone?: "good" | "warn" | "neutral" | "bad" }>) {
  const label = String(children);
  const normalized = label.toLowerCase();
  const derived = tone !== "neutral" ? tone : ["success", "healthy", "registered", "synced", "ready"].some((word) => normalized.includes(word))
    ? "good" : ["failed", "error", "unavailable"].some((word) => normalized.includes(word))
      ? "bad" : ["retry", "reconciliation", "stale", "busy"].some((word) => normalized.includes(word)) ? "warn" : "neutral";
  return <span className={`status-badge badge-${derived}`}><i />{children}</span>;
}

function Sha({ value }: { value: string | null }) {
  if (!value) return <span className="muted">—</span>;
  return <span className="sha-wrap"><code title={value}>{value.slice(0, 7)}</code><button className="icon-button copy-sha" title="Copy full SHA" aria-label="Copy full SHA" onClick={() => { void navigator.clipboard?.writeText(value); }}><Copy size={13} /></button></span>;
}

function EventTable({ events, compact = false }: { events: EventRecord[]; compact?: boolean }) {
  return <div className="table-wrap"><table><thead><tr><th>Event</th><th>Repository</th><th>Branch / SHA</th><th>Outcome</th><th>Received</th></tr></thead><tbody>
    {events.map((event) => <tr key={event.id}>
      <td><span className="event-type"><WebhookIcon size={14} />{event.eventType}</span><small className="table-subline">{providerLabel(event.provider)}</small></td>
      <td>{event.repositoryId ? <Link className="table-link" to={`/repositories/${event.repositoryId}`}>{event.repositoryId.slice(0, 8)}</Link> : <span className="muted">Unknown</span>}</td>
      <td><span>{event.branch ?? "—"}</span><small className="table-subline"><Sha value={event.commitSha} /></small></td>
      <td><StatusBadge tone={event.disposition === "ACCEPTED" ? "good" : event.disposition === "IGNORED" ? "warn" : "neutral"}>{event.disposition}</StatusBadge><small className="table-subline">{event.validationStatus}</small></td>
      <td><span className="nowrap">{compact ? formatRelative(event.receivedAt) : formatDate(event.receivedAt)}</span></td>
    </tr>)}
  </tbody></table></div>;
}

function JobTable({ jobs, compact = false }: { jobs: Job[]; compact?: boolean }) {
  return <div className="table-wrap"><table><thead><tr><th>Job</th><th>Repository</th><th>Commit</th><th>Status</th><th>Queued</th><th><span className="sr-only">Open</span></th></tr></thead><tbody>
    {jobs.map((job) => <tr key={job.id}>
      <td><Link className="job-cell" to={`/jobs/${job.id}`}><code>{job.id.slice(0, 8)}</code><small>{job.source.replaceAll("_", " ")}</small></Link></td>
      <td>{job.repositoryId ? <Link className="table-link" to={`/repositories/${job.repositoryId}`}>{job.repositoryId.slice(0, 8)}</Link> : <span className="muted">—</span>}</td>
      <td><Sha value={job.requestedCommitSha ?? job.deployedCommitSha} /></td><td><StatusBadge>{shownStatus(job)}</StatusBadge><small className="table-subline">{job.attempt}/{job.maxAttempts} attempts</small></td>
      <td><span className="nowrap">{compact ? formatRelative(job.queuedAt) : formatDate(job.queuedAt)}</span></td><td><Link to={`/jobs/${job.id}`} className="row-open" aria-label={`Job details ${job.id.slice(0, 8)}`}><ChevronRight size={17} /></Link></td>
    </tr>)}
  </tbody></table></div>;
}

function EmptyState({ icon, title, detail, action }: { icon: React.ReactNode; title: string; detail: string; action?: React.ReactNode }) {
  return <div className="empty-state"><span className="empty-icon">{icon}</span><h3>{title}</h3><p>{detail}</p>{action}</div>;
}

function LoadingRows() {
  return <div className="loading-rows" role="status" aria-label="Loading data"><span /><span /><span /></div>;
}

function LoadMoreButton({ loading, onClick }: { loading: boolean; onClick: () => void }) {
  return <div className="load-more"><button className="button button-secondary" type="button" disabled={loading} onClick={onClick}>
    {loading ? <LoaderCircle size={15} className="spin" /> : <ArrowDownToLine size={15} />} Load more
  </button></div>;
}

function ErrorBanner({ message, onRetry }: { message: string; onRetry?: () => void }) {
  return <div className="error-banner page-error" role="alert"><AlertCircle size={16} /><span>{message}</span>{onRetry && <button className="text-link" onClick={onRetry}>Retry</button>}</div>;
}

function ConfirmDialog({ open, title, message, onCancel, onConfirm, busy, confirmLabel = "Remove", children }: {
  open: boolean; title: string; message: string; onCancel: () => void; onConfirm: () => void; busy: boolean; confirmLabel?: string; children?: ReactNode;
}) {
  const dialog = useRef<HTMLElement>(null);
  useEffect(() => {
    if (!open) return;
    const previous = document.activeElement;
    dialog.current?.querySelector<HTMLButtonElement>("button")?.focus();
    return () => { if (previous instanceof HTMLElement && previous.isConnected) previous.focus(); };
  }, [open]);
  if (!open) return null;
  return <div className="dialog-backdrop" role="presentation"><section ref={dialog} className="confirm-dialog" role="alertdialog" aria-modal="true" aria-labelledby="confirm-title" aria-describedby="confirm-copy" onKeyDown={(event) => {
    if (event.key === "Escape" && !busy) { event.preventDefault(); onCancel(); }
    if (event.key !== "Tab") return;
    const buttons = Array.from(dialog.current?.querySelectorAll<HTMLElement>("button:not(:disabled), input:not(:disabled)") ?? []);
    const first = buttons[0];
    const last = buttons.at(-1);
    if (!first) { event.preventDefault(); return; }
    if (event.shiftKey && document.activeElement === first) { event.preventDefault(); last?.focus(); }
    else if (!event.shiftKey && document.activeElement === last) { event.preventDefault(); first.focus(); }
  }}>
    <span className="dialog-warning"><AlertCircle size={20} /></span><h2 id="confirm-title">{title}</h2><p id="confirm-copy">{message}</p>
    {children}
    <div className="form-actions"><button className="button button-secondary" disabled={busy} onClick={onCancel}>Cancel</button><button className="button button-danger" disabled={busy} onClick={onConfirm}>{busy ? <LoaderCircle size={15} className="spin" /> : confirmLabel === "Remove" ? <X size={15} /> : <Check size={15} />} {confirmLabel}</button></div>
  </section></div>;
}

function formatDate(value: string | null) {
  if (!value) return "Never";
  const date = new Date(value);
  return Number.isNaN(date.valueOf()) ? "—" : new Intl.DateTimeFormat(LOCALE, { dateStyle: "medium", timeStyle: "short" }).format(date);
}

function formatRelative(value: string) {
  const date = new Date(value);
  if (Number.isNaN(date.valueOf())) return "—";
  const minutes = Math.round((date.valueOf() - Date.now()) / 60000);
  const formatter = new Intl.RelativeTimeFormat(LOCALE, { numeric: "auto" });
  if (Math.abs(minutes) < 60) return formatter.format(minutes, "minute");
  const hours = Math.round(minutes / 60);
  if (Math.abs(hours) < 24) return formatter.format(hours, "hour");
  return formatter.format(Math.round(hours / 24), "day");
}

function timelineLabel(entry: JobLogEntry) {
  if (entry.event === "job.queued") return "Job queued";
  if (entry.event === "job.started") return "Worker started";
  if (entry.state === "SUCCESS") return "Workspace updated · reindex requested";
  if (entry.state === "FAILED") return "Job failed";
  return entry.state;
}

