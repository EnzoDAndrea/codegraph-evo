# Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
"""Bounded telemetry, trusted peers and private process health."""
from __future__ import annotations

import ipaddress
import json
import logging
import os
import re
import shutil
import threading
import time
import urllib.request
from datetime import datetime, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

from sqlalchemy import func, inspect, select
from sqlalchemy.orm import Session

from .credential_key_check import verify_or_initialize_key_check
from .credentials import CredentialEncryptionService
from .models import Base, ReindexOutbox, UpdateJob, ProjectVersion, WorkspacePublishIntent, utc_now

PROVIDERS = ('github_public', 'github', 'github_enterprise', 'gitlab', 'manual', 'unknown')
SOURCES = ('WEBHOOK', 'MANUAL_UPLOAD', 'MANUAL_SYNC', 'RETRY', 'ROLLBACK', 'unknown')
OUTCOMES = ('success', 'failure', 'unknown')
COUNTERS = ('webhook_received_total', 'webhook_invalid_total', 'update_jobs_total',
            'update_jobs_failed_total', 'reindex_requests_total', 'credential_decrypt_failures_total', 'retention_removed_total')
HISTOGRAMS = ('update_duration_seconds', 'git_fetch_duration_seconds',
              'webhook_request_duration_seconds', 'queue_wait_duration_seconds')
BUCKETS = (.01, .05, .1, .5, 1, 5, 30, 120, 600)
FIELDS = {'correlation_id', 'event_id', 'job_id', 'repository_id', 'attempt', 'state',
          'duration_ms', 'error_code', 'status', 'route',
          'operation_id', 'target_revision', 'retry_count', 'previous_job_id',
          'previous_state', 'previous_error_code', 'next_retry_at', 'origin',
          'mode', 'fencing_epoch', 'phase', 'transition', 'engine_sequence',
          'error_kind', 'worker_pid', 'files', 'parsed', 'skipped', 'symbols', 'vectors',
          'native_status', 'ack_present', 'mismatch_fields',
          # worker_error: redacted cause, phase and classification (manager.worker_diagnostics).
          'component', 'error_chain', 'error_origin', 'error_detail', 'retryable', 'sqlstate', 'errno'}


def positive(name, default):
    value = int(os.getenv(name, str(default)))
    if value <= 0:
        raise ValueError(f'{name} must be positive')
    return value


def retention_days():
    return positive('RETENTION_DAYS', 90)


def dedupe_days():
    return positive('DEDUPE_RETENTION_DAYS', 365)


def trusted_peer(host):
    networks = [ipaddress.ip_network(item.strip()) for item in
                os.getenv('TRUSTED_PROXY_NETWORKS', '').split(',') if item.strip()]
    try:
        address = ipaddress.ip_address(host)
    except ValueError:
        return False
    return any(address in network for network in networks)


def client_address(request):
    peer = request.client.host if request.client else 'unknown'
    forwarded = request.headers.get('X-Real-IP', '')
    if trusted_peer(peer):
        try:
            return str(ipaddress.ip_address(forwarded))
        except ValueError:
            pass
    return peer


class SafeFormatter(logging.Formatter):
    def __init__(self, service):
        super().__init__()
        self.service = service

    def format(self, record):
        # Dependency messages, args, exceptions and stack traces are never serialized.
        data = dict(timestamp=datetime.now(timezone.utc).isoformat(), level=record.levelname,
                    service=self.service, version='0.1.0', event='dependency_log')
        if getattr(record, 'safe_event', None):
            data['event'] = record.safe_event
            data.update({key: value for key, value in getattr(record, 'safe_fields', {}).items()
                         if key in FIELDS and isinstance(value, (str, int, float, bool))})
        return json.dumps(data, separators=(',', ':'))


def configure_logging(service):
    handler = logging.StreamHandler()
    handler.setFormatter(SafeFormatter(service))
    root = logging.getLogger()
    root.handlers[:] = [handler]
    root.setLevel(logging.INFO)
    for name in ('uvicorn', 'uvicorn.error', 'uvicorn.access', 'sqlalchemy', 'alembic'):
        logger = logging.getLogger(name)
        logger.handlers.clear()
        logger.propagate = True


def event(name, *, level=logging.INFO, **fields):
    if not re.fullmatch(r'[a-z_]{1,64}', name):
        raise ValueError('Event name must be static')
    logging.getLogger('codegraph.operations').log(level, '', extra={'safe_event': name, 'safe_fields': fields})


class Registry:
    def __init__(self):
        self.lock = threading.Lock()
        self.values = {}
        self.heartbeat = 0.0

    def labels(self, provider, source, outcome):
        return (provider if provider in PROVIDERS else 'unknown',
                source if source in SOURCES else 'unknown', outcome if outcome in OUTCOMES else 'unknown')

    def inc(self, name, *, provider='unknown', source='unknown', outcome='unknown', amount=1):
        if name not in COUNTERS or amount < 0:
            raise ValueError('Unknown metric')
        key = (name, self.labels(provider, source, outcome))
        with self.lock:
            self.values[key] = self.values.get(key, 0) + amount

    def observe(self, name, value, *, provider='unknown', source='unknown', outcome='unknown'):
        if name not in HISTOGRAMS or value < 0:
            raise ValueError('Invalid histogram')
        key = (name, self.labels(provider, source, outcome))
        with self.lock:
            counts, total, count = self.values.get(key, ([0] * len(BUCKETS), 0., 0))
            self.values[key] = ([c + (value <= b) for c, b in zip(counts, BUCKETS)], total + value, count + 1)

    def beat(self):
        with self.lock:
            self.heartbeat = time.time()

    def render(self):
        lines = []
        with self.lock:
            values = dict(self.values)
            heartbeat = self.heartbeat
        for name in COUNTERS + HISTOGRAMS:
            lines += [f'# HELP {name} CodeGraph process telemetry.',
                      f'# TYPE {name} ' + ('counter' if name in COUNTERS else 'histogram')]
            entries = [(labels, value) for (metric, labels), value in values.items() if metric == name]
            if not entries:
                entries = [(('unknown', 'unknown', 'unknown'), 0 if name in COUNTERS else ([0]*len(BUCKETS), 0, 0))]
            for (provider, source, outcome), value in entries:
                labels = f'provider="{provider}",source="{source}",outcome="{outcome}"'
                if name in COUNTERS:
                    lines.append(f'{name}{{{labels}}} {value}')
                else:
                    counts, total, count = value
                    for bound, number in zip(BUCKETS, counts):
                        lines.append(f'{name}_bucket{{{labels},le="{bound}"}} {number}')
                    lines += [f'{name}_bucket{{{labels},le="+Inf"}} {count}',
                              f'{name}_count{{{labels}}} {count}', f'{name}_sum{{{labels}}} {total}']
        lines.append(f'worker_loop_heartbeat_timestamp_seconds {heartbeat}')
        return '\n'.join(lines) + '\n'


registry = Registry()


def snapshot(engine, root, signals, service):
    checks = {'database': False, 'credential_key': False, 'codegraph': False,
              'loop': service != 'worker' or time.time() - registry.heartbeat <= 60}
    gauges = {}
    with Session(engine) as db:
        if not set(Base.metadata.tables).issubset(inspect(engine).get_table_names()):
            raise RuntimeError('Incomplete schema')
        checks['database'] = True
        try:
            verify_or_initialize_key_check(db, CredentialEncryptionService.from_environment(), allow_initialize=False)
            checks['credential_key'] = True
        except Exception:
            pass
        for metric, predicate, column in (
            ('queue', UpdateJob.status.in_(('QUEUED', 'WAITING_RETRY')), UpdateJob.queued_at),
            ('outbox_pending', ReindexOutbox.status == 'PENDING', ReindexOutbox.created_at),
        ):
            model = UpdateJob if metric == 'queue' else ReindexOutbox
            count, oldest = db.execute(select(func.count(), func.min(column)).select_from(model).where(predicate)).one()
            if oldest and oldest.tzinfo is None:
                oldest = oldest.replace(tzinfo=timezone.utc)
            gauges[metric + '_depth'] = count
            gauges[metric + '_oldest_age_seconds'] = max(0, (utc_now() - oldest).total_seconds()) if oldest else 0
        from sqlalchemy import exists, or_
        gauges['retention_protected_jobs'] = db.scalar(select(func.count()).select_from(UpdateJob).where(
            UpdateJob.expires_at < utc_now(), or_(*[exists(select(model.id).where(model.job_id == UpdateJob.id))
            for model in (ProjectVersion, WorkspacePublishIntent, ReindexOutbox)])))
        gauges['jobs_active'] = db.scalar(select(func.count()).select_from(UpdateJob).where(
            UpdateJob.lease_expires_at.is_not(None)))
        oldest_heartbeat = db.scalar(select(func.min(UpdateJob.heartbeat_at)).where(UpdateJob.lease_expires_at.is_not(None)))
        if oldest_heartbeat and oldest_heartbeat.tzinfo is None:
            oldest_heartbeat = oldest_heartbeat.replace(tzinfo=timezone.utc)
        gauges['job_heartbeat_age_seconds'] = max(0, (utc_now()-oldest_heartbeat).total_seconds()) if oldest_heartbeat else 0
    gauges['codegraph_quiescent'] = int((signals / 'quiesce-request').exists())
    try:
        with urllib.request.urlopen('http://codegraph:8080/ping', timeout=1) as response:
            checks['codegraph'] = response.status == 200
    except Exception:
        pass
    disk = shutil.disk_usage(root)
    gauges.update(projects_free_bytes=disk.free, projects_free_ratio=disk.free / disk.total)
    return checks, gauges


def start_exporter(engine, root: Path, signals: Path, service):
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_GET(self):
            if self.path not in ('/metrics', '/health', '/ready'):
                self.send_error(404)
                return
            if self.path == '/health':
                self.send_response(200)
                self.send_header('Content-Type', 'application/json')
                self.end_headers()
                self.wfile.write(json.dumps({'loop_alive': service != 'worker' or time.time()-registry.heartbeat <= 60}).encode())
                return
            try:
                checks, gauges = snapshot(engine, root, signals, service)
                ready = checks['database'] and checks['credential_key'] and checks['loop']
                code = 200 if self.path != '/ready' or ready else 503
                if self.path == '/metrics':
                    body = registry.render() + ''.join(f'{name} {value}\n' for name, value in gauges.items())
                    body += ''.join(f'{name}_ready {int(value)}\n' for name, value in checks.items())
                    content_type = 'text/plain; version=0.0.4'
                else:
                    body, content_type = json.dumps({'checks': checks}), 'application/json'
            except Exception:
                code, body, content_type = 503, '{"code":"DEPENDENCY_UNAVAILABLE"}', 'application/json'
            self.send_response(code)
            self.send_header('Content-Type', content_type)
            self.end_headers()
            self.wfile.write(body.encode())
    server = ThreadingHTTPServer(('0.0.0.0', positive('OPERATIONS_PORT', 9090)), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server
