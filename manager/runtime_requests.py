# Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
"""private operator lifecycle requests from durable DB state."""
import argparse
from datetime import datetime, timedelta
import json
import os
from pathlib import Path

from sqlalchemy import select
from sqlalchemy.orm import Session

from .database import get_engine
from .models import ApplicationSetting, Repository, RepositoryRuntime, UpdateJob, utc_now
from .repository_runtime import repository_id, repository_mode
from .runtime_decommission import deleted_runtime_requests, require_drained, purge_repository_records
from .runtime_provisioning_status import CODES, provisioning_status, status_key


def pending_runtime_requests(db):
    if not repository_mode():
        return []
    queued = select(UpdateJob.id).where(
        UpdateJob.repository_id == Repository.id, UpdateJob.status == "QUEUED",
    ).exists()
    ready = select(RepositoryRuntime.repository_id).where(
        RepositoryRuntime.repository_id == Repository.id,
        RepositoryRuntime.state.in_(["active", "shadow", "tombstoned"]),
    ).exists()
    return list(db.scalars(select(Repository.id).where(
        Repository.enabled.is_(True), Repository.deleted_at.is_(None), queued, ~ready,
    ).order_by(Repository.created_at, Repository.id).limit(1000)))


def require_eligible(db, value):
    repository = db.get(Repository, repository_id(value))
    runtime = db.get(RepositoryRuntime, value)
    if not repository or repository.deleted_at is not None or (runtime and runtime.state == "tombstoned"):
        raise ValueError("REPOSITORY_NOT_FOUND")
    if not repository.enabled:
        raise ValueError("REPOSITORY_DISABLED")


def main():
    parser = argparse.ArgumentParser()
    group = parser.add_mutually_exclusive_group()
    group.add_argument("--lifecycle", action="store_true")
    group.add_argument("--eligible")
    group.add_argument("--drained")
    group.add_argument("--purge-records")
    group.add_argument("--status", nargs=3, metavar=("UUID", "CODE", "ATTEMPT"))
    group.add_argument("--probe", nargs=2, metavar=("UUID", "STATE"))
    options = parser.parse_args()
    with Session(get_engine(os.environ["DATABASE_URL"])) as db:
        if not repository_mode():
            if options.lifecycle or options.eligible or options.drained or options.purge_records or options.status or options.probe:
                raise ValueError("REPOSITORY_SCOPE_UNSUPPORTED")
            print("[]")
        elif options.eligible:
            require_eligible(db, options.eligible)
        elif options.drained:
            require_drained(db, options.drained)
        elif options.purge_records:
            purge_repository_records(db, options.purge_records)
        elif options.status:
            value, code, attempt = options.status
            repository_id(value)
            if code not in CODES:
                raise ValueError("RUNTIME_STATUS_INVALID")
            attempt = int(attempt)
            row = db.get(ApplicationSetting, status_key(value))
            terminal = code in {"RUNTIME_ACTIVE", "RUNTIME_DECOMMISSIONED"}
            data = dict(stage="decommissioned" if code == "RUNTIME_DECOMMISSIONED" else "active" if code == "RUNTIME_ACTIVE" else "pending",
                        reasonCode=code, attempt=attempt, retryAt=None if terminal else
                        (utc_now() + timedelta(seconds=(30,120,600)[min(max(attempt-1,0),2)])).isoformat())
            if row:
                row.value = data
                row.version += 1
            else:
                db.add(ApplicationSetting(key=status_key(value), value=data))
            db.commit()
        elif options.probe:
            from .kubernetes_runtime_controller import mcp_probe
            value, expected = options.probe
            repository_id(value)
            if expected not in {"active", "removed"}:
                raise ValueError("RUNTIME_STATUS_INVALID")
            key = Path(os.environ["CODEGRAPH_MCP_API_KEY_FILE"]).read_text().strip()
            if not mcp_probe(os.environ["CODEGRAPH_MCP_URL"], key, value, router=True, removed=expected == "removed"):
                raise ValueError("K8S_ROUTING_NOT_READY")
        elif options.lifecycle:
            pending, deleted = pending_runtime_requests(db), deleted_runtime_requests(db)
            print(json.dumps(dict(pending=pending, deleted=deleted,
                                  status={value: provisioning_status(db, value) for value in pending+deleted})))
        else:
            print(json.dumps(pending_runtime_requests(db)))


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError) as error:
        # No traceback/secret configuration in child stderr.
        raise SystemExit(str(error) if str(error) in CODES else "RUNTIME_REQUEST_INVALID") from None
