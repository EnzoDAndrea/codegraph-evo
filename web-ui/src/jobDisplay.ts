// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
// a sync job is shown completed only after the indexing that covers its
// publication succeeded. The state is derived by the API (`displayStatus`, `indexing`); the
// persisted `status` stays the one the filters use.
import type { Job } from "./types";

export function shownStatus(job: Job): string {
  return job.displayStatus ?? job.status;
}

export function indexingNote(job: Job): string | null {
  if (job.status !== "SUCCESS") return null;
  switch (job.indexing?.state) {
    case "indexed": return "Workspace published and indexed.";
    case "indexing": return "Workspace published; indexing in progress.";
    case "superseded": return "Workspace published; replaced by a more recent sync, which the indexing follows.";
    case "index_failed": return "Workspace published; indexing failed.";
    case "not_requested": return "Workspace published; reindex requested.";
    default: return "Workspace published; indexing status not available.";
  }
}
