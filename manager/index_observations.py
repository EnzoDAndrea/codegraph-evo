# Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
"""independent, bounded observations; never controls a job."""
from __future__ import annotations

import json
import math
import os
import stat
import threading
import time
from dataclasses import dataclass
from datetime import datetime, timezone
from pathlib import Path
from uuid import UUID

from pydantic import ValidationError
from sqlalchemy import select
from sqlalchemy.orm import Session

from .models import EngineResourceObservation, RepositoryResourceObservation, RepositoryRuntime, IndexJob, IndexJobObservation, utc_now
from .schemas import EngineResourceSample, IndexOperationSnapshot, IndexProgress


@dataclass(frozen=True)
class ObservationConfig:
    poll: int = 5
    collect: int = 2
    stale: int = 15
    warning: float = 80
    critical: float = 95

    @classmethod
    def environment(cls):
        try:
            value = cls(int(os.getenv("INDEX_OBSERVATION_POLL_SECONDS", "5")),
                        int(os.getenv("INDEX_OBSERVATION_COLLECT_SECONDS", "2")),
                        int(os.getenv("INDEX_OBSERVATION_STALE_SECONDS", "15")),
                        float(os.getenv("INDEX_RESOURCE_WARNING_PERCENT", "80")),
                        float(os.getenv("INDEX_RESOURCE_CRITICAL_PERCENT", "95")))
            if not (1 <= value.poll <= 30 and 1 <= value.collect <= value.poll and
                    value.stale >= 3 * value.poll and 0 < value.warning < value.critical <= 100):
                raise ValueError
            return value
        except ValueError:
            raise ValueError("INDEX_OBSERVATION_CONFIG_INVALID") from None


def _utc(value):
    return value.replace(tzinfo=timezone.utc) if value.tzinfo is None else value.astimezone(timezone.utc)


def _time(value):
    if not isinstance(value, str) or len(value) > 40:
        raise ValueError
    parsed = datetime.fromisoformat(value.replace("Z", "+00:00"))
    if parsed.tzinfo is None:
        raise ValueError
    return _utc(parsed)


def _integer(value, minimum=0):
    if type(value) is not int or not minimum <= value <= 2**63 - 1:
        raise ValueError
    return value


def counter_projection(raw):
    counts = {}
    inconsistent = False
    for field in ("processed", "total", "succeeded", "skipped", "failed"):
        value = raw.get(field)
        if value is not None and (type(value) is not int or not 0 <= value <= 2**63 - 1):
            inconsistent = True
            value = None
        counts[field] = value
    processed, total = counts["processed"], counts["total"]
    if processed is not None:
        inconsistent |= total is not None and processed > total
        inconsistent |= sum(counts[key] or 0 for key in ("succeeded", "skipped", "failed")) > processed
    state = "inconsistent" if inconsistent else (
        "not_required" if raw.get("phaseState") == "not_required" else (
        "unknown_total" if total is None or processed is None else "empty" if total == 0 else "known"))
    percent = None
    if state == "known":
        percent = (processed * 1000 // total) / 10
        if raw.get("phaseState") == "running":
            percent = min(percent, 99.9)
    return {**counts, "counterState": state, "percent": percent}


def _snapshot_list(raw):
    if not isinstance(raw, list) or len(raw) > 500:
        raise ValueError
    items = [IndexOperationSnapshot.model_validate(item).model_dump(mode="json", by_alias=True) for item in raw]
    if len({item["repositoryId"] for item in items}) != len(items):
        raise ValueError
    return sorted(items, key=lambda item: item["repositoryId"])


def read_snapshot(directory):
    # Open directory and file without following symlinks, including the final directory.
    directory_fd = os.open(directory, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        descriptor = os.open("engine-observation.json", os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=directory_fd)
        try:
            info = os.fstat(descriptor)
            if not stat.S_ISREG(info.st_mode) or info.st_size > 131072:
                raise ValueError
            with os.fdopen(descriptor, "rb", closefd=False) as stream:
                content = stream.read(131073)
            if len(content) > 131072:
                raise ValueError
            def no_duplicates(pairs):
                result = {}
                for key, value in pairs:
                    if key in result:
                        raise ValueError
                    result[key] = value
                return result
            return json.loads(content, object_pairs_hook=no_duplicates,
                              parse_constant=lambda _: (_ for _ in ()).throw(ValueError()))
        finally:
            os.close(descriptor)
    finally:
        os.close(directory_fd)


class ObservationCollector:
    def __init__(self, engine, directory: Path, config=None, *, repository_id=None, role=None):
        self.engine, self.directory = engine, directory
        self.config = config or ObservationConfig.environment()
        self.heartbeat = None
        self.error = None
        self.progress_error = None
        self.resource_error = None
        self.error_operation = None
        self._last_envelope = None
        self.repository_id, self.role = repository_id, role

    def healthy(self):
        return self.heartbeat is not None and 0 <= time.monotonic() - self.heartbeat <= self.config.stale

    def collect_once(self, *, now=None):
        now = now or utc_now()
        try:
            raw = read_snapshot(self.directory)
            if not isinstance(raw, dict) or type(raw.get("schemaVersion")) is not int or raw["schemaVersion"] != 1:
                raise ValueError
            if self.repository_id and (raw.get("repositoryId") != self.repository_id or raw.get("role") != self.role):
                raise ValueError
            instance = str(UUID(raw["engineInstanceId"]))
            sequence = _integer(raw["sequence"])
            sampled = _time(raw["sampledAt"])
            if (sampled - now).total_seconds() > 2:
                raise ValueError
            common = {"engineInstanceId": instance, "sequence": sequence,
                      "sampledAt": sampled, "collectedAt": now}
            if self._last_envelope == (instance, sequence):
                return False
            with Session(self.engine) as db:
                old_resource = db.get(RepositoryResourceObservation, (self.repository_id, self.role)) if self.repository_id else db.get(EngineResourceObservation, 1)
                if old_resource and old_resource.engine_instance_id == instance:
                    if sequence < old_resource.sequence:
                        raise ValueError
                    if sequence == old_resource.sequence:
                        self.error = None
                        return False
                if old_resource and sampled < _utc(old_resource.sampled_at):
                    raise ValueError
                self.resource_error = None
                self.progress_error = None
                self.error_operation = None
                try:
                    fields = EngineResourceSample.model_fields
                    resources = {key: raw["resources"].get(field.alias) for key, field in fields.items()
                                 if key not in ("engine_instance_id", "sequence", "sampled_at", "collected_at", "peak_memory_bytes", "peak_operation_id")}
                    resources = EngineResourceSample.model_validate({**resources, **common})
                    # Derived percentages and denominators never trusted from an input file.
                    for metric in ("cpu", "memory"):
                        limit_state = getattr(resources, f"{metric}_limit_state")
                        limit = resources.cpu_limit_cores if metric == "cpu" else resources.memory_limit_bytes
                        usage = resources.cpu_cores if metric == "cpu" else resources.memory_bytes
                        if (limit_state == "finite") != (limit is not None):
                            raise ValueError
                        percent = None if limit is None or usage is None else 100 * usage / limit
                        if percent is not None and not math.isfinite(percent):
                            raise ValueError
                        setattr(resources, f"{metric}_percent", percent)
                    if self.role == "builder":
                        self._peak(resources, old_resource, raw.get("progress"))
                    payload = resources.model_dump(mode="json", by_alias=True)
                    if old_resource is None:
                        old_resource = RepositoryResourceObservation(repository_id=self.repository_id, role=self.role) if self.repository_id else EngineResourceObservation(slot=1)
                        db.add(old_resource)
                    self._assign(old_resource, common, payload)
                except (ValueError, TypeError, KeyError, ValidationError):
                    self.resource_error = "INVALID"
                progress = raw.get("progress")
                if progress is not None:
                    try:
                        operation = str(UUID(progress["operationId"]))
                        self.error_operation = operation
                        attempt = _integer(progress["attempt"], 1)
                        job = db.scalar(select(IndexJob).where(IndexJob.operation_id == operation))
                        if self.repository_id and (job is None or job.repository_id != self.repository_id):
                            raise ValueError
                        if self.repository_id and job.scope == "repository":
                            # Native progress is read only from the UUID builder's
                            # private telemetry directory and matched to its DB request.
                            if self.role != "builder" or progress.get("scope") != "global":
                                raise ValueError
                            progress = dict(progress, scope="repository")
                        if job is None or attempt != job.attempt or progress.get("scope") != job.scope or (
                                progress.get("expectedModel") != job.expected_model) or job.request_snapshots is None or (
                                _snapshot_list(progress.get("snapshots")) != _snapshot_list(job.request_snapshots)):
                            self.progress_error = "UNCORRELATED"
                        else:
                            old = db.get(IndexJobObservation, job.id)
                            if old and old.engine_instance_id == instance and old.sequence >= sequence:
                                raise ValueError
                            previous = old.payload if old and old.attempt == attempt else None
                            if previous and previous.get("generation") is not None and (
                                    progress.get("generation") != previous["generation"]):
                                raise ValueError
                            projected = {field.alias: progress.get(field.alias) for key, field in IndexProgress.model_fields.items()
                                         if key not in ("engine_instance_id", "sequence", "sampled_at", "collected_at",
                                                        "model", "counter_state", "percent", "total_changed")}
                            projected.update(common, model=job.expected_model, **counter_projection(progress))
                            changed = bool(previous and previous["phase"] == progress.get("phase") and (
                                previous["total"] != progress.get("total")))
                            revision = _integer(progress.get("totalRevision"))
                            if previous and previous["phase"] == progress.get("phase"):
                                if revision < previous["totalRevision"] or (changed and revision <= previous["totalRevision"]):
                                    raise ValueError
                                if previous["processed"] is not None and projected["processed"] is not None and (
                                        projected["processed"] < previous["processed"]):
                                    raise ValueError
                            projected["totalChanged"] = changed
                            projected = IndexProgress.model_validate(projected)
                            if projected.last_advanced_at and ((projected.last_advanced_at.tzinfo is None) or
                                    projected.last_advanced_at > sampled):
                                raise ValueError
                            if old is None:
                                old = IndexJobObservation(job_id=job.id)
                                db.add(old)
                            old.operation_id, old.attempt = operation, attempt
                            self._assign(old, common, projected.model_dump(mode="json", by_alias=True))
                    except (ValueError, TypeError, KeyError, ValidationError):
                        self.progress_error = "INVALID"
                db.commit()
            self.error = None
            self._last_envelope = (instance, sequence)
            return True
        except FileNotFoundError:
            self.error = "MISSING"
            return False
        except (OSError, ValueError, TypeError, KeyError, RecursionError):
            self.error = "MISSING" if not self.directory.exists() else "INVALID"
            return False
        except Exception:
            # Database/unexpected failure is not allowed to terminate indexing or leak input.
            self.error = "COLLECTOR_UNAVAILABLE"
            return False
        finally:
            self.heartbeat = time.monotonic()

    @staticmethod
    def _peak(resources, old, progress):
        """a new operation starts again; a builder that waits changes nothing."""
        before = old.payload if old else {}
        peak, operation = before.get("peakMemoryBytes"), before.get("peakOperationId")
        try:
            current = str(UUID(progress["operationId"]))
        except (KeyError, TypeError, ValueError, AttributeError):
            current = None  # what is wrong in the progress is said with the progress
        if current:
            peak = max((value for value in (peak if current == operation else None, resources.memory_bytes) if value is not None), default=None)
            operation = current
        resources.peak_memory_bytes, resources.peak_operation_id = peak, operation and UUID(operation)

    @staticmethod
    def _assign(row, common, payload):
        row.engine_instance_id = common["engineInstanceId"]
        row.sequence = common["sequence"]
        row.sampled_at, row.collected_at, row.payload = common["sampledAt"], common["collectedAt"], payload

    def run(self, stop):
        while not stop.is_set():
            self.collect_once()
            stop.wait(self.config.collect)

    def observation_state(self, row, *, job=None, now=None):
        now = now or utc_now()
        if not self.healthy():
            return "unavailable", "COLLECTOR_UNAVAILABLE"
        error = self.error or (self.resource_error if job is None else (
            self.progress_error if self.error_operation == job.operation_id else None))
        if error:
            return "unavailable", error
        if row is None or (job is not None and (row.attempt != job.attempt or row.operation_id != job.operation_id)):
            return "unavailable", "MISSING"
        ages = [(now - _utc(timestamp)).total_seconds() for timestamp in (row.sampled_at, row.collected_at)]
        if any(age < -2 or age > self.config.stale for age in ages):
            return "stale", "STALE"
        return "fresh", None


class RepositoryObservationCollector(ObservationCollector):
    """Collect private role directories without substituting a global sample."""
    def __init__(self, engine, directory, config=None):
        super().__init__(engine, directory, config)
        self.collectors = {}

    def collect_once(self, *, now=None):
        try:
            with Session(self.engine) as db:
                ids = db.scalars(select(RepositoryRuntime.repository_id).where(RepositoryRuntime.state == "active")).all()
            for value in ids:
                for role in ("reader", "builder"):
                    child = self.collectors.setdefault((value, role), ObservationCollector(
                        self.engine, self.directory / value / role, self.config, repository_id=value, role=role))
                    child.collect_once(now=now)
            self.error = None
            return True
        except Exception:
            self.error = "COLLECTOR_UNAVAILABLE"
            return False
        finally:
            self.heartbeat = time.monotonic()

    def observation_state(self, row, *, job=None, now=None):
        if job is not None and job.repository_id:
            child = self.collectors.get((job.repository_id, "builder"))
            if child is None:
                return "unavailable", "MISSING"
            return child.observation_state(row, job=job, now=now)
        return super().observation_state(row, job=job, now=now)
