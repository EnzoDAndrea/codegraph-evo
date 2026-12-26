// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
import { useEffect, useRef, useState } from "react";
import { IndexJobHistory } from "./IndexJobHistory";
import { api, ApiFailure } from "./api";
import { LOCALE } from "./locale";
import type { BuilderLifecycle, EngineResources, EngineResourceSample, IndexJob, IndexObservation, Page } from "./types";

const terminal = (status: string) => ["SUCCESS", "FAILED", "UNVERIFIABLE", "SUPERSEDED"].includes(status);
const phases: Record<string, string> = {
  preparation: "Preparation", waiting: "Starting the engine", parsing: "Reading files", linking: "Linking references", embedding: "Embedding",
  pruning: "Cleanup", persistence: "Saving", publication: "Copy, check and publication", idle: "Idle",
};
const lifecycles: Record<Exclude<BuilderLifecycle, "always_on">, string> = {
  off: "Off: it starts by itself when an indexing begins and, while off, uses no memory or CPU.",
  starting: "Starting: the indexing begins in a few seconds.",
  running: "Running: it shuts down by itself one minute after the indexing ends.",
};
const units: Record<string, string> = { files: "files", symbols: "symbols", batches: "batches" };
const timestamp = (value?: string | null) => value ? new Date(value).toLocaleString(LOCALE, { dateStyle: "medium", timeStyle: "medium" }) : "Not available";
const value = (number: number | null | undefined, suffix: string) => number == null ? "Not available" : `${number.toLocaleString(LOCALE, { maximumFractionDigits: 2 })} ${suffix}`;

export function sampleIsFresh(envelope: { state: string; observedAt: string; staleAfterSeconds: number }, sample: { sampledAt: string; collectedAt: string } | null, received: number, now: number) {
  if (envelope.state !== "fresh" || !sample) return false;
  const elapsed = Math.max(0, now - received);
  return [sample.sampledAt, sample.collectedAt].every((date) => {
    const age = Date.parse(envelope.observedAt) - Date.parse(date) + elapsed;
    return Number.isFinite(age) && age >= -2000 && age <= envelope.staleAfterSeconds * 1000;
  });
}

const cores = (number: number | null | undefined) => value(number, number === 1 ? "core" : "cores");
const gib = (bytes: number | null | undefined) => value(bytes == null ? null : bytes / 2**30, "GiB");
const visibility = (state?: string) => state === "complete" ? "complete" : state === "partial" ? "partial" : "not available";
const limit = (state?: string) => state === "unlimited" ? "unlimited" : state === "finite" ? "observable" : "not available";

function Resources({ envelope, received, clock }: { envelope?: EngineResources | null; received: number; clock: number }) {
  if (!envelope) return <p>CPU and memory data on the way.</p>;
  const sample = envelope.sample;
  const fresh = sampleIsFresh(envelope, sample ?? null, received, clock);
  const pressure = (percent: number | null | undefined) => !fresh || percent == null ? "" : percent >= envelope.thresholds.criticalPercent ? "High pressure" : percent >= envelope.thresholds.warningPercent ? "Warning" : "";
  return <>
    <p>{fresh ? "Sample up to date" : "Sample stale or not available"} · Usage of the whole container</p>
    <div className="telemetry-resource-grid">
      <div><b>CPU</b><p>{cores(sample?.cpuCores)} / {cores(sample?.cpuLimitCores)}</p>
        <p>{value(sample?.cpuPercent, "%")} {pressure(sample?.cpuPercent)}</p><small>Limit: {limit(sample?.cpuLimitState)} · visibility {visibility(sample?.cpuLimitVisibility)}</small></div>
      <div><b>Memory</b><p>{gib(sample?.memoryBytes)} / {gib(sample?.memoryLimitBytes)}</p>
        <p>{value(sample?.memoryPercent, "%")} {pressure(sample?.memoryPercent)}</p>{sample?.peakMemoryBytes != null && <p>Peak of this indexing: {gib(sample.peakMemoryBytes)}</p>}<small>Limit: {limit(sample?.memoryLimitState)} · visibility {visibility(sample?.memoryLimitVisibility)} · cache included</small></div>
    </div>
    <small>Source: {sample?.source ?? "Not available"} · Window: {value(sample?.windowSeconds, "s")} · Sample: {timestamp(sample?.sampledAt)}</small>
  </>;
}

/** history, never shown as what is in use now. */
function LastBuild({ sample }: { sample?: EngineResourceSample | null }) {
  if (!sample) return <p>No indexing recorded.</p>;
  return <p>Last indexing: {timestamp(sample.sampledAt)}{sample.peakMemoryBytes != null && <> · peak memory measured {gib(sample.peakMemoryBytes)} of {gib(sample.memoryLimitBytes)}, cache included</>}.</p>;
}

export function IndexTelemetry({ job, onJob, onJobs, repositoryId }: { repositoryId?: string; job: IndexJob | null; onJob?: (job: IndexJob) => void; onJobs?: (jobs: IndexJob[]) => void }) {
  const [enabled, setEnabled] = useState(true);
  const [manual, setManual] = useState(0);
  const [clock, setClock] = useState(Date.now());
  const [resources, setResources] = useState<{ data: EngineResources; received: number } | null>(null);
  const [readerResources, setReaderResources] = useState<EngineResources | null>(null);
  const [lifecycle, setLifecycle] = useState<BuilderLifecycle>("always_on");
  const [observation, setObservation] = useState<{ data: IndexObservation; received: number } | null>(null);
  const [error, setError] = useState(false);
  const callback = useRef(onJob);
  callback.current = onJob;
  const jobsCallback = useRef(onJobs);
  jobsCallback.current = onJobs;
  const observedJob = useRef<string | null>(null);
  const manualVersion = useRef(manual);

  useEffect(() => {
    setResources(null);
    setReaderResources(null);
    setObservation(null);
    setError(false);
  }, [repositoryId]);

  useEffect(() => {
    const timer = window.setInterval(() => setClock(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, []);

  useEffect(() => {
    let disposed = false;
    let fetching = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let request: AbortController | null = null;
    const initial = manualVersion.current !== manual;
    manualVersion.current = manual;
    const selectedId = job?.id ?? null;
    const selectedOperation = job?.operationId;
    const changed = observedJob.current !== selectedId;
    observedJob.current = selectedId;
    if (changed) setObservation(null);
    let readProgress = changed || initial || !terminal(job?.status ?? "QUEUED");
    let interval = 5000;

    const poll = async () => {
      if (disposed || fetching || document.visibilityState === "hidden") return;
      fetching = true;
      request = new AbortController();
      const timeout = window.setTimeout(() => request?.abort(), 8000);
      try {
        const calls = [(repositoryId ? api.get<EngineResources & { roles: Record<"reader" | "builder", Pick<EngineResources, "state" | "sample"> & { lifecycle?: BuilderLifecycle }> }>(`/repositories/${repositoryId}/engine/resources`, request.signal).then((data): EngineResources => {
          if (!disposed) {
            setReaderResources({ ...data, ...data.roles.reader, reasonCode: null });
            const reported = data.roles.builder.lifecycle;
            setLifecycle(reported && Object.hasOwn(lifecycles, reported) ? reported : "always_on");
          }
          return { ...data, ...data.roles.builder, reasonCode: null };
        }) : api.get<EngineResources>("/engine/resources", request.signal)).then((data) => {
          if (!data.thresholds || !Number.isFinite(data.thresholds.warningPercent) || !Number.isFinite(data.thresholds.criticalPercent) ||
              !Number.isInteger(data.refreshIntervalSeconds) || data.refreshIntervalSeconds < 1 || data.refreshIntervalSeconds > 30 ||
              !["fresh", "stale", "unavailable"].includes(data.state)) throw new Error("Invalid resource observation");
          if (!disposed) { setResources({ data, received: Date.now() }); interval = Math.max(1000, data.refreshIntervalSeconds * 1000); }
        })];
        if (jobsCallback.current) calls.push(api.get<Page<IndexJob>>(repositoryId ? `/repositories/${repositoryId}/index-jobs?limit=50` : "/index-jobs?limit=50", request.signal).then((page) => {
          if (!disposed) jobsCallback.current?.(page.items);
        }));
        if (selectedId && readProgress) {
          calls.push(api.get<IndexObservation>(`/index-jobs/${selectedId}/observation`, request.signal).then((data) => {
            if (!["fresh", "stale", "unavailable"].includes(data.state)) throw new Error("Invalid progress observation");
            if (!disposed && data.jobId === selectedId && data.operationId === selectedOperation) setObservation({ data, received: Date.now() });
          }));
          calls.push(api.get<IndexJob>(`/index-jobs/${selectedId}`, request.signal).then((data) => {
            if (!disposed && data.id === selectedId && data.operationId === selectedOperation) {
              readProgress = !terminal(data.status);
              callback.current?.(data);
            }
          }));
        }
        const results = await Promise.allSettled(calls);
        if (!disposed) {
          const failed = results.filter((result) => result.status === "rejected");
          setError(failed.length > 0);
          if (failed.some((result) => result.status === "rejected" && result.reason instanceof ApiFailure && result.reason.status === 401)) {
            setEnabled(false);
            return;
          }
        }
      } finally {
        window.clearTimeout(timeout);
        fetching = false;
        if (!disposed && enabled) timer = window.setTimeout(() => void poll(), interval);
      }
    };
    const visibility = () => {
      if (document.visibilityState === "hidden") { window.clearTimeout(timer); request?.abort(); }
      else if (enabled) { window.clearTimeout(timer); void poll(); }
    };
    document.addEventListener("visibilitychange", visibility);
    if (enabled || initial || changed) void poll();
    return () => { disposed = true; window.clearTimeout(timer); request?.abort(); document.removeEventListener("visibilitychange", visibility); };
  }, [job?.id, job?.operationId, repositoryId, enabled, manual]);

  const currentObservation = observation?.data.jobId === job?.id ? observation : null;
  const progress = currentObservation?.data.progress;
  const progressFresh = currentObservation && sampleIsFresh(currentObservation.data, progress ?? null, currentObservation.received, clock);
  const sample = resources?.data.sample;
  const resourcesFresh = resources && sampleIsFresh(resources.data, sample ?? null, resources.received, clock);
  const onDemand = repositoryId && lifecycle !== "always_on" ? lifecycle : null;
  return <section className="index-telemetry" aria-label="Engine progress and resources">
    <div className="telemetry-controls"><h3>Progress and resources</h3>
      <label><input type="checkbox" checked={enabled} onChange={(event) => setEnabled(event.target.checked)} /> Automatic refresh {resources?.data.refreshIntervalSeconds ?? 5} s</label>
      <button className="button button-secondary" onClick={() => setManual((n) => n + 1)}>Refresh samples</button>
    </div>
    {error && <p role="status">Collection not available. The latest samples keep their date.</p>}
    {job && <div className="telemetry-progress">
      <h4>Job progress · {job.status === "RECONCILING" ? progressFresh
        ? progress?.phaseState === "running" ? "Indexing in progress · waiting for final confirmation" : "Phase finished · waiting for final confirmation"
        : "Waiting for final confirmation · engine status to be checked" : job.status}</h4>
      {terminal(job.status) && <><p>Started: {timestamp(job.startedAt)} · Finished: {timestamp(job.completedAt)}</p>{job.errorCode && <p>Job error: <code>{job.errorCode}</code></p>}</>}
      {terminal(job.status) && <IndexJobHistory key={`${job.id}:${job.attempt}`} job={job} />}
      {progress ? <>
        <p><b>{phases[progress.phase] ?? progress.phase}</b>{progress.unit ? ` · ${units[progress.unit]}` : ""} · {terminal(job.status) ? "Last past sample" : progressFresh ? "Sample up to date" : "Sample stale or not available"}</p>
        {!terminal(job.status) && !progress.unit && <p>This phase has no percentage.</p>}
        {(progress.unit || progress.processed != null || progress.total != null) && <p>{progress.processed ?? "Not available"} / {progress.total ?? "Not available"}{progress.percent != null ? ` · ${progress.percent.toFixed(1)}%` : " · Progress unknown"}</p>}
        {!terminal(job.status) && <div className="telemetry-bar" role="progressbar" aria-label={`Progress ${phases[progress.phase]}`} aria-valuemin={0} aria-valuemax={100} aria-valuenow={progress.percent ?? undefined}>
          <span className={progress.percent == null ? "telemetry-bar-unknown" : undefined} style={progress.percent == null ? undefined : { width: `${progress.percent}%` }} />
        </div>}
        {progress.percent === 99.9 && progress.processed === progress.total && <p>Finishing the phase</p>}
        {progress.counterState === "inconsistent" && <p>Inconsistent counters: percentage not available.</p>}
        {progress.counterState === "empty" && <p>Empty phase</p>}
        {progress.counterState === "not_required" && <p>Phase not required</p>}
        {progress.totalChanged && <p>Total updated · revision {progress.totalRevision}</p>}
        {((!terminal(job.status) && progress.unit) || [progress.succeeded, progress.skipped, progress.failed].some((count) => count != null)) && <p>Succeeded {progress.succeeded ?? "Not available"} · {progress.phase === "embedding" ? "Reused" : "Skipped"} {progress.skipped ?? "Not available"} · Errors {progress.failed ?? "Not available"}</p>}
        <small>Sample: {timestamp(progress.sampledAt)} · Last progress: {timestamp(progress.lastAdvancedAt)}</small>
        <p className="telemetry-caption">{terminal(job.status) ? "The counters describe the last sampled phase. See the counts by phase in the job’s durable logs." : "The percentage describes the phase. The job is complete only after the ACK."}</p>
      </> : <p>{terminal(job.status) ? "Past sample not available. See the job’s outcome and durable logs." : repositoryId && lifecycle === "starting" ? "The builder is starting: progress arrives in a few seconds." : "Related progress not available."}</p>}
    </div>}
    {!repositoryId ? <>
      <h4>Engine container resources</h4>
      <Resources envelope={resources?.data} received={resources?.received ?? 0} clock={clock} />
    </> : <>
      <section aria-label="Reader">
        <h4>Reader</h4>
        <p>Always on: it answers questions about the code.</p>
        <Resources envelope={readerResources} received={resources?.received ?? 0} clock={clock} />
      </section>
      <section aria-label="Builder">
        <h4>Builder</h4>
        {onDemand && <p role="status" className={`builder-lifecycle builder-${lifecycle}`}>{lifecycles[onDemand]}</p>}
        {onDemand === "off" ? <LastBuild sample={sample} />
          : onDemand && !resourcesFresh ? <p>{onDemand === "running" ? "CPU and memory data on the way." : "CPU and memory appear as soon as it is running."}</p>
          : <Resources envelope={resources?.data} received={resources?.received ?? 0} clock={clock} />}
      </section>
    </>}
    <p className="telemetry-caption">Thresholds: warning {resources?.data.thresholds?.warningPercent ?? "?"}% · high {resources?.data.thresholds?.criticalPercent ?? "?"}%. Resources do not prove that the job is progressing.</p>
  </section>;
}
