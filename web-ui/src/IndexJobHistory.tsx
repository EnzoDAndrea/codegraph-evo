// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
import { useEffect, useState } from "react";
import { api } from "./api";
import { LOCALE } from "./locale";
import type { IndexJob, IndexLog, Page } from "./types";

export function IndexJobHistory({ job }: { job: IndexJob }) {
  const [result, setResult] = useState<{ id: string; attempt: number; logs: IndexLog[]; error: boolean } | null>(null);
  useEffect(() => {
    let disposed = false;
    const controller = new AbortController();
    const read = async () => {
      try {
        const logs: IndexLog[] = [];
        const cursors = new Set<string>();
        let cursor: string | null = null;
        do {
          const query = new URLSearchParams({ limit: "100", ...(cursor ? { cursor } : {}) });
          const page = await api.get<Page<IndexLog>>(`/index-jobs/${job.id}/logs?${query}`, controller.signal);
          if (disposed) return;
          logs.push(...page.items);
          cursor = page.nextCursor;
          if (cursor && cursors.has(cursor)) throw new Error("Repeated cursor");
          if (cursor) cursors.add(cursor);
        } while (cursor);
        if (!disposed) setResult({ id: job.id, attempt: job.attempt, logs, error: false });
      } catch {
        if (!disposed) setResult({ id: job.id, attempt: job.attempt, logs: [], error: true });
      }
    };
    void read();
    return () => { disposed = true; controller.abort(); };
  }, [job.id, job.attempt]);
  const current = result?.id === job.id && result.attempt === job.attempt ? result : null;
  const logs = current?.logs.filter((entry) => entry.attempt === job.attempt) ?? [];
  const completed = (phase: string) => logs.filter((entry) => entry.phase === phase && entry.event === "completed").sort((a, b) => b.sequence - a.sequence)[0];
  const parsing = completed("parsing");
  const embedding = completed("embedding");
  const counters = [
    ["Files examined", parsing?.counts.files], ["Files parsed", parsing?.counts.parsed],
    ["Files skipped", parsing?.counts.skipped], ["Embedding vectors", embedding?.counts.vectors],
  ] as const;
  const errors = [...new Set([job.errorCode, ...logs.filter((entry) => entry.event === "failed").map((entry) => entry.code)].filter(Boolean))];
  const label = (state?: string) => state === "complete" ? "Complete" : state === "not_required" ? "Not required" : state === "failed" ? "Failed" : "Not verified";
  return <div aria-label="Job history summary">
    <h5>History summary · attempt {job.attempt}</h5>
    {job.ack && <p>Graph: {label(job.ack.graph)} · Embedding: {label(job.ack.embedding)} · Persistence: {label(job.ack.persistence)}</p>}
    {!current ? <p>Loading past counts…</p> : current.error ? <p>Past counts could not be loaded. Select the job to try again.</p> : <>
      {counters.some(([, count]) => count != null) ? <dl className="detail-list">{counters.filter(([, count]) => count != null).map(([name, count]) => <div key={name}><dt>{name}</dt><dd>{count!.toLocaleString(LOCALE)}</dd></div>)}</dl> : <p>No counts kept in the logs of this attempt.</p>}
      <small>Counts come from the completed phases in the durable logs. The vectors do not tell how many were newly computed.</small>
    </>}
    {errors.length > 0 && <p>Recorded errors: {errors.join(" · ")}</p>}
  </div>;
}
