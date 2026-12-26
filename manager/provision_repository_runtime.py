# Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
"""Operator command for fresh registry entries and UUID roots.

Does not create containers, delete data, expose credentials or migrate indexes.
Use after fresh schema initialization and capacity/manifests review.
"""
import argparse
import os
from pathlib import Path

from sqlalchemy import select
from sqlalchemy.orm import Session

from .database import get_engine
from .initialize import initialize_workspace_lock, initialize_telemetry_directory
from .models import Repository, RepositoryRuntime, utc_now
from .repository_runtime import preflight_runtime_mode, repository_id, repository_mode, scoped_root


def provision(db, value, projects, signals, telemetry, *, activate=False):
    if not repository_mode():
        raise ValueError("REPOSITORY_SCOPE_UNSUPPORTED")
    value=repository_id(value)
    preflight_runtime_mode(db)
    repository=db.scalar(select(Repository).where(Repository.id == value).with_for_update().execution_options(populate_existing=True))
    if repository is None or repository.deleted_at is not None:
        raise ValueError("REPOSITORY_NOT_FOUND")
    if activate and not repository.enabled:
        raise ValueError("REPOSITORY_DISABLED")
    runtime=db.scalar(select(RepositoryRuntime).where(RepositoryRuntime.repository_id == value).with_for_update().execution_options(populate_existing=True))
    if runtime and runtime.state == "tombstoned":
        raise ValueError("REPOSITORY_NOT_FOUND")
    initialize_workspace_lock(scoped_root(projects,value))
    scoped_root(signals,value).mkdir(parents=True,exist_ok=True)
    for role in ("reader","builder"):
        initialize_telemetry_directory(scoped_root(telemetry,value)/role)
    if runtime is None:
        runtime=RepositoryRuntime(repository_id=value,endpoint_key="repo-"+value,state="pending",routing_epoch=1)
        db.add(runtime)
    if activate and runtime.state != "active":
        runtime.state="active"
        runtime.routing_epoch+=1
    runtime.updated_at=utc_now()
    db.commit()
    return runtime


if __name__ == "__main__":
    parser=argparse.ArgumentParser()
    parser.add_argument("repository_id")
    parser.add_argument("--activate",action="store_true",help="Enable admission after reviewing capacity and reader/builder health")
    options=parser.parse_args()
    with Session(get_engine(os.environ["DATABASE_URL"])) as db:
        runtime=provision(db,options.repository_id,Path(os.getenv("PROJECTS_ROOT","/projects")),
            Path(os.getenv("SIGNAL_DIR","/signals")),Path(os.getenv("CODEGRAPH_TELEMETRY_DIR","/telemetry")),activate=options.activate)
        print(runtime.repository_id+" "+runtime.state)
