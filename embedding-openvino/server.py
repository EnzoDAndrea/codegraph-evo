"""codegraph-embedding-openvino.

OpenAI embeddings API (`POST /v1/embeddings`, `GET /v1/models`) serving
jinaai/jina-code-embeddings-0.5b (OpenVINO IR, FP16 weights) under one alias, the contract of
`codegraph-embedding` read by the CodeGraph remote client: `embeddingProfile`, `max_model_len`,
`truncatesInput` (inputs over the context are truncated on the right, as the model card does).
Task prefixes are added by the clients (queryPrefix/documentPrefix).

Environment:
- `CODEGRAPH_EMBEDDING_MODEL`: alias served (default `embeddings_small`)
- `CODEGRAPH_EMBEDDING_MODEL_DIR`: IR + tokenizer (default `/opt/model`)
- `CODEGRAPH_EMBEDDING_MODEL_EXPORT`: `1` in the public image: a missing model is downloaded
  (pinned revision) and exported with `export.py`'s verification at the first start, into a temporary directory renamed
  into place under a lock; `/health` answers meanwhile, `/ready` only after the model is loaded
- `CODEGRAPH_EMBEDDING_TOKEN_FILE`: Bearer token required when set
- `CODEGRAPH_OPENVINO_DEVICE`: `CPU` (default) or `GPU[.n]`
- `CODEGRAPH_OPENVINO_PRECISION`: inference precision `f16` or `f32` (default `f16` on GPU,
  `f32` on CPU). A precision the device cannot run is a startup error, never a silent change.
- `CODEGRAPH_OPENVINO_CACHE_DIR`: compiled model cache
- `CODEGRAPH_OPENVINO_THREADS`: CPU inference threads (default: OpenVINO's, every core)
- `CODEGRAPH_EMBEDDING_MAX_TOKENS` (8192), `CODEGRAPH_EMBEDDING_MAX_INPUTS` (256),
  `CODEGRAPH_EMBEDDING_MAX_BYTES` (8 MiB), `CODEGRAPH_EMBEDDING_BATCH_TOKENS` (padded tokens of one inference: 8192
  on the GPU, 16384 on the CPU,; it only groups texts, never cuts one)
- `CODEGRAPH_EMBEDDING_INTERACTIVE_MAX_INPUTS` (2): requests with at most this many inputs are interactive
  header `X-Codegraph-Embedding-Priority: interactive|bulk` overrides it.
- `CODEGRAPH_EMBEDDING_HEARTBEAT_SECONDS` (30, `0` disables), `CODEGRAPH_EMBEDDING_STALL_SECONDS` (120, 45 on GPU): worker
  heartbeat line and warning for a model batch running longer than the threshold (a GPU that never
  completes an inference is visible in the log).
- `CODEGRAPH_EMBEDDING_BATCH_DEADLINE_SECONDS` (300, 90 on GPU per, `0` disables, at least 10): a
  model batch running longer ends the process with code 70 so Docker/Kubernetes restart the container (an inference stuck in the GPU
  driver cannot be interrupted from inside); `/ready` and `/health` answer 503 `stalled` meanwhile.
- `CODEGRAPH_EMBEDDING_QUARANTINE_FILE` (default `<CODEGRAPH_OPENVINO_CACHE_DIR>/stalled-rows-v1.json`, GPU only): before
  that exit the fingerprints (sha256 of the token ids, never the text) of the stuck batch's rows are written here; after
  the restart those rows run on the CPU, the others stay on the GPU, so the client's retry of
  the same texts succeeds instead of stalling the GPU again.

one worker runs one model batch at a time; bulk requests are split into their batches and an interactive
request's batches run before the bulk batches not yet started, so a query never waits behind a whole indexing queue.
"""
import asyncio
import hashlib
import heapq
import hmac
import itertools
import json
import logging
import fcntl
import os
import shutil
import subprocess
import sys
import threading
import time
from contextlib import asynccontextmanager
from pathlib import Path

import numpy as np
from fastapi import FastAPI, Request
from fastapi.responses import JSONResponse

log = logging.getLogger("codegraph-embedding-openvino")


def setting(name, default=None):
    value = os.environ.get(name, "")
    return value if value else default


def number(name, default, kind=int):
    try:
        return kind(setting(name, default))
    except ValueError:
        raise SystemExit(f"{name} is not a number") from None


class Config:
    def __init__(self):
        self.alias = setting("CODEGRAPH_EMBEDDING_MODEL", "embeddings_small")
        self.model_dir = Path(setting("CODEGRAPH_EMBEDDING_MODEL_DIR", "/opt/model"))
        self.export = setting("CODEGRAPH_EMBEDDING_MODEL_EXPORT", "") in ("1", "true")
        token_file = setting("CODEGRAPH_EMBEDDING_TOKEN_FILE")
        self.token = Path(token_file).read_text().strip() if token_file else None
        self.device = setting("CODEGRAPH_OPENVINO_DEVICE", "CPU")
        kind = self.device.split(".")[0]
        if kind not in ("CPU", "GPU") or (self.device != kind and not self.device[len(kind) + 1:].isdigit()):
            raise SystemExit(f"unsupported CODEGRAPH_OPENVINO_DEVICE {self.device}")
        self.precision = setting("CODEGRAPH_OPENVINO_PRECISION", "f16" if kind == "GPU" else "f32")
        if self.precision not in ("f16", "f32"):
            raise SystemExit(f"unsupported CODEGRAPH_OPENVINO_PRECISION {self.precision}")
        self.cache_dir = setting("CODEGRAPH_OPENVINO_CACHE_DIR")
        self.threads = number("CODEGRAPH_OPENVINO_THREADS", 0)
        self.max_tokens = number("CODEGRAPH_EMBEDDING_MAX_TOKENS", 8192)
        self.max_inputs = number("CODEGRAPH_EMBEDDING_MAX_INPUTS", 256)
        self.max_bytes = number("CODEGRAPH_EMBEDDING_MAX_BYTES", 8 << 20)
        # at most 8192 padded tokens per inference on the GPU (the UHD 770 hung in the i915 driver on
        # ~16k-token batches); the limit only groups texts, a longer text still runs whole in a batch of its own
        self.batch_tokens = number("CODEGRAPH_EMBEDDING_BATCH_TOKENS", 8192 if kind == "GPU" else 16384)
        self.interactive_inputs = number("CODEGRAPH_EMBEDDING_INTERACTIVE_MAX_INPUTS", 2)
        self.heartbeat_seconds = max(0.0, number("CODEGRAPH_EMBEDDING_HEARTBEAT_SECONDS", 30, float))
        # on the GPU a stuck inference never comes back (i915 fence expired ~20 s after the
        # submission), so it restarts after 90 s instead of 300 s; the CPU keeps room for its slowest batch
        gpu = kind == "GPU"
        self.stall_seconds = max(1.0, number("CODEGRAPH_EMBEDDING_STALL_SECONDS", 45 if gpu else 120, float))
        deadline = number("CODEGRAPH_EMBEDDING_BATCH_DEADLINE_SECONDS", 90 if gpu else 300, float)
        self.deadline_seconds = 0.0 if deadline <= 0 else max(10.0, deadline)
        # rows of a batch that stalled the GPU, persisted across the restart (GPU only)
        quarantine = setting("CODEGRAPH_EMBEDDING_QUARANTINE_FILE") or (
            str(Path(self.cache_dir) / "stalled-rows-v1.json") if self.cache_dir else None)
        self.quarantine_file = quarantine if kind == "GPU" else None


def fingerprint(ids):
    """identity of one tokenized row (client prefix included), never its text."""
    return hashlib.sha256(np.asarray(ids, dtype=np.int64).tobytes()).hexdigest()


class Quarantine:
    """fingerprints of the rows that were running when a batch went over the deadline, for
    one embedding profile, at most `limit` (oldest out first); written atomically, read at startup."""

    def __init__(self, path, limit=10000):
        self.path, self.limit = Path(path), limit
        self.profile, self.rows = None, {}
        self.lock = threading.Lock()

    def load(self, profile):
        self.profile = profile
        try:
            data = json.loads(self.path.read_text())
            stored = data.get("profile")
            rows = [r for r in data.get("rows", []) if isinstance(r, str)]
        except FileNotFoundError:
            stored, rows = profile, []
        except (OSError, ValueError, AttributeError) as exc:
            log.warning("quarantine file=%s unreadable (%s): starting empty", self.path, type(exc).__name__)
            stored, rows = None, []
        match = stored == profile
        with self.lock:
            self.rows = dict.fromkeys(rows[-self.limit:]) if match else {}
        if not match:
            try:
                self.save()
            except OSError as exc:
                log.error("quarantine file=%s not written: %s: %s", self.path, type(exc).__name__, exc)
        log.info("quarantine file=%s rows=%d profile_match=%s", self.path, len(self.rows), str(match).lower())

    def __contains__(self, row):
        return row in self.rows

    def __len__(self):
        return len(self.rows)

    def add(self, rows):
        with self.lock:
            for row in rows:
                self.rows.pop(row, None)
                self.rows[row] = None
            while len(self.rows) > self.limit:
                self.rows.pop(next(iter(self.rows)))
        self.save()

    def save(self):
        with self.lock:
            data = json.dumps({"version": 1, "profile": self.profile, "rows": list(self.rows)})
        temporary = self.path.with_name(self.path.name + ".tmp")
        self.path.parent.mkdir(parents=True, exist_ok=True)
        with open(temporary, "w") as handle:
            handle.write(data)
            handle.flush()
            os.fsync(handle.fileno())
        os.replace(temporary, self.path)


# files of a complete export (export.py writes the report; a failed verification is never renamed
# into place, so a directory with all of them is a verified export)
MODEL_FILES = ("openvino_model.xml", "openvino_model.bin", "tokenizer.json", "export-report.json")


def model_complete(model_dir):
    return all((Path(model_dir) / name).is_file() for name in MODEL_FILES)


def run_export(out):
    """Runs the exporter (bytecode in the public image) in a child process: torch never stays in the server."""
    here = Path(__file__).resolve().parent
    exporter = next((p for p in (here / "export.pyc", here / "export.py") if p.is_file()), None)
    if exporter is None:
        raise RuntimeError("MODEL_EXPORTER_MISSING")
    env = dict(os.environ, HF_HOME=str(Path(out).parent / ".hf-cache"), HF_HUB_DISABLE_TELEMETRY="1")
    try:
        result = subprocess.run([sys.executable, str(exporter), str(out)], env=env, stdout=subprocess.PIPE,
                                stderr=subprocess.STDOUT, text=True)
    finally:
        shutil.rmtree(env["HF_HOME"], ignore_errors=True)
    if result.returncode:
        tail = result.stdout.strip().splitlines()[-1:] or [f"exit {result.returncode}"]
        raise RuntimeError(f"MODEL_EXPORT_FAILED: {tail[0][:300]}")


def ensure_model(model_dir, exporter=None):
    """A verified export in `model_dir`: kept when complete, otherwise built once (lock) and renamed into place."""
    model_dir, exporter = Path(model_dir), exporter or run_export
    if model_complete(model_dir):
        return False
    model_dir.parent.mkdir(parents=True, exist_ok=True)
    with open(model_dir.parent / f".{model_dir.name}.lock", "w") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        if model_complete(model_dir):  # another process finished while this one waited
            return False
        work = model_dir.parent / f".{model_dir.name}.export-{os.getpid()}"
        shutil.rmtree(work, ignore_errors=True)
        log.info("model missing in %s: download and export (first start)", model_dir)
        try:
            exporter(work)
            if not model_complete(work):
                raise RuntimeError("MODEL_EXPORT_INCOMPLETE")
            if model_dir.exists():
                shutil.rmtree(model_dir)  # an incomplete leftover, never a verified export
            os.rename(work, model_dir)
        finally:
            shutil.rmtree(work, ignore_errors=True)
        log.info("model exported to %s", model_dir)
        return True


def load_model(config):
    if config.export:
        ensure_model(config.model_dir)
    return OpenVinoEncoder(config)


class OpenVinoEncoder:
    """Tokenize, run the IR on the device, last-token pooling, L2 normalisation."""

    def __init__(self, config):
        import openvino as ov
        from tokenizers import Tokenizer

        core = ov.Core()
        if config.cache_dir:
            core.set_property({"CACHE_DIR": config.cache_dir})
        kind = config.device.split(".")[0]
        devices = core.available_devices
        if config.device not in devices and not any(d.startswith(config.device + ".") for d in devices):
            raise SystemExit(f"OpenVINO device {config.device} not available: {devices}")
        if config.precision == "f16" and "FP16" not in core.get_property(config.device, "OPTIMIZATION_CAPABILITIES"):
            raise SystemExit(f"OpenVINO device {config.device} cannot run f16 inference")
        properties = {"INFERENCE_PRECISION_HINT": config.precision, "PERFORMANCE_HINT": "LATENCY"}
        if kind == "CPU" and config.threads:
            properties["INFERENCE_NUM_THREADS"] = config.threads
        self.model = core.compile_model(config.model_dir / "openvino_model.xml", config.device, properties)
        self.core, self.cpu, self.cpu_lock = core, None, threading.Lock()
        precision = self.model.get_property("INFERENCE_PRECISION_HINT")
        self.precision = precision if isinstance(precision, str) else precision.to_string()
        self.device_name = core.get_property(config.device, "FULL_DEVICE_NAME")
        self.tokenizer = Tokenizer.from_file(str(config.model_dir / "tokenizer.json"))
        self.tokenizer.no_padding()
        self.tokenizer.enable_truncation(config.max_tokens)
        self.config = config
        self.dimension = int(self.model.output(0).get_partial_shape()[2].get_length())
        report = json.loads((config.model_dir / "export-report.json").read_text())
        identity = ";".join([
            "codegraph-embedding-openvino-v1", f"openvino={ov.get_version()}",
            f"model={report['repository']}@{report['revision']}", f"weights={report['weights']}",
            f"device={kind}", f"precision={self.precision}", "pooling=last", "normalized",
            f"max_tokens={config.max_tokens}", "files=" + ",".join(f"{k}:{v}" for k, v in sorted(report["files"].items()))])
        self.profile = hashlib.sha256(identity.encode()).hexdigest()
        self.lock = threading.Lock()

    def cpu_model(self):
        """the same IR compiled on the CPU in f32, at the first quarantined row."""
        with self.cpu_lock:
            if self.cpu is None:
                properties = {"INFERENCE_PRECISION_HINT": "f32", "PERFORMANCE_HINT": "LATENCY"}
                if self.config.threads:
                    properties["INFERENCE_NUM_THREADS"] = self.config.threads
                self.cpu = self.core.compile_model(self.config.model_dir / "openvino_model.xml", "CPU", properties)
                log.info("quarantine cpu model compiled (f32) for the rows that stalled the GPU")
            return self.cpu

    def batches(self, encodings, indices=None, limit=None):
        indices = range(len(encodings)) if indices is None else indices
        limit = limit or self.config.batch_tokens
        order = sorted(indices, key=lambda i: -len(encodings[i].ids))
        batch = []
        for index in order:
            longest = len(encodings[batch[0]].ids) if batch else len(encodings[index].ids)
            if batch and longest * (len(batch) + 1) > limit:
                yield batch
                batch = []
            batch.append(index)
        if batch:
            yield batch

    def plan(self, texts, quarantined=None):
        """one callable per model batch (each fills its rows of the vectors) and the
        function returning (vectors, tokens) once every batch ran. Same batches and vectors as `encode`.
        rows whose fingerprint `quarantined` holds run on the CPU in batches of their own."""
        encodings = self.tokenizer.encode_batch(texts)
        vectors = [None] * len(texts)
        prints = [fingerprint(e.ids) for e in encodings]
        on_cpu = [i for i in range(len(texts)) if quarantined is not None and prints[i] in quarantined]
        on_device = sorted(set(range(len(texts))) - set(on_cpu))

        def unit(batch, cpu=False):
            width = max(len(encodings[i].ids) for i in batch)

            def run():
                ids = np.zeros((len(batch), width), dtype=np.int64)
                mask = np.zeros((len(batch), width), dtype=np.int64)
                for row, index in enumerate(batch):
                    tokens = encodings[index].ids
                    ids[row, :len(tokens)] = tokens
                    mask[row, :len(tokens)] = 1
                with self.lock:
                    model = self.cpu_model() if cpu else self.model
                    hidden = model({"input_ids": ids, "attention_mask": mask})[0]
                last = hidden[np.arange(len(batch)), mask.sum(axis=1) - 1].astype(np.float32)
                with np.errstate(invalid="ignore", divide="ignore"):
                    last /= np.linalg.norm(last, axis=1, keepdims=True)
                for row, index in enumerate(batch):
                    vectors[index] = last[row].tolist()
            run.rows, run.tokens = len(batch), len(batch) * width  # shape of the running batch
            run.cpu = cpu  # counted as cpu_rows in the request log
            run.fingerprints = [] if cpu else [prints[i] for i in batch]
            return run

        units = [unit(batch) for batch in self.batches(encodings, on_device)]
        units += [unit(batch, cpu=True) for batch in self.batches(encodings, on_cpu, 16384)]
        return units, lambda: (vectors, sum(len(e.ids) for e in encodings))

    def encode(self, texts):
        """The normalized vectors of `texts` and the number of tokens embedded."""
        units, result = self.plan(texts)
        for run in units:
            run()
        return result()


class BatchScheduler:
    """a single worker thread runs model batches by (priority, arrival); priority 0
    (interactive) before 1 (bulk), FIFO inside a class. A job is the batches of one request."""

    def __init__(self):
        self.heap, self.order = [], itertools.count()
        self.condition = threading.Condition()
        self.stopped = False
        # what the worker is doing, read by the heartbeat (never the input text)
        self.running, self.done, self.last_done = None, 0, None
        self.device = "unknown"  # device name for the log lines, set when the model is loaded
        self.thread = threading.Thread(target=self.work, name="embedding-batches", daemon=True)
        self.thread.start()

    def submit(self, priority, units, finished):
        """Queue `units`; `finished(error, started, inference_seconds)` is called from the worker at the end."""
        job = {"left": len(units), "error": None, "started": None, "inference": 0.0, "finished": finished}
        with self.condition:
            for run in units:
                heapq.heappush(self.heap, (priority, next(self.order), job, run))
            self.condition.notify()

    def work(self):
        while True:
            with self.condition:
                while not self.heap and not self.stopped:
                    self.condition.wait()
                if self.stopped:
                    return
                _, _, job, run = heapq.heappop(self.heap)
            if job["error"] is None:
                begin = time.monotonic()
                if job["started"] is None:
                    job["started"] = begin
                self.running = {"begin": begin, "rows": getattr(run, "rows", 0), "tokens": getattr(run, "tokens", 0),
                                "stalled": False, "fingerprints": getattr(run, "fingerprints", ())}
                try:
                    run()
                except Exception as exc:  # noqa: BLE001 - only this request fails
                    job["error"] = exc
                    # the engine's own error (type, message, traceback), never the input text
                    log.error("batch failed rows=%d tokens=%d device=%s error=%s: %s", self.running["rows"],
                              self.running["tokens"], self.device, type(exc).__name__, str(exc)[:1000],
                              exc_info=exc)
                end = time.monotonic()
                job["inference"] += end - begin
                if self.running["stalled"]:
                    log.warning("batch recovered after_ms=%d", (end - begin) * 1000)
                self.running, self.done, self.last_done = None, self.done + 1, end
            job["left"] -= 1
            if job["left"] == 0:
                job["finished"](job["error"], job["started"], job["inference"])

    def stop(self):
        with self.condition:
            self.stopped = True
            self.condition.notify_all()

    def heartbeat(self, stall_seconds, device, quarantined=None):
        """one line on the worker; a WARNING while the running batch is over `stall_seconds`.
        `quarantined=<n>` at the end while the quarantine is active."""
        tail = "" if quarantined is None else f" quarantined={quarantined}"
        now, running = time.monotonic(), self.running
        with self.condition:
            pending = len(self.heap)
        last_done = -1 if self.last_done is None else int((now - self.last_done) * 1000)
        if running is None:
            log.info("heartbeat state=idle batches_done=%d pending_batches=%d running_ms=0 running_rows=0 "
                     "running_tokens=0 last_done_ago_ms=%d device=%s%s", self.done, pending, last_done, device, tail)
            return
        elapsed = int((now - running["begin"]) * 1000)
        if elapsed >= stall_seconds * 1000:
            running["stalled"] = True
            log.warning("batch stalled running_ms=%d running_rows=%d running_tokens=%d pending_batches=%d device=%s",
                        elapsed, running["rows"], running["tokens"], pending, device)
        log.info("heartbeat state=running batches_done=%d pending_batches=%d running_ms=%d running_rows=%d "
                 "running_tokens=%d last_done_ago_ms=%d device=%s%s", self.done, pending, elapsed, running["rows"],
                 running["tokens"], last_done, device, tail)


def error(status, code, message):
    kind = "authentication_error" if status == 401 else "invalid_request_error"
    return JSONResponse({"error": {"message": message, "type": kind, "param": None, "code": code}}, status_code=status)


def create_app(config, load_encoder, abort=None):
    """`abort(code)` ends the process (default `os._exit`: the worker thread may be stuck in native code)."""
    abort = abort or os._exit
    state = {"encoder": None, "failed": None, "stalled": False}
    scheduler = BatchScheduler()
    scheduler.device = config.device
    quarantine_file = getattr(config, "quarantine_file", None)
    quarantine = Quarantine(quarantine_file) if quarantine_file else None
    if quarantine is None and config.device.split(".")[0] == "GPU":
        log.warning("quarantine disabled: neither CODEGRAPH_EMBEDDING_QUARANTINE_FILE nor CODEGRAPH_OPENVINO_CACHE_DIR "
                    "is set, a batch that stalls the GPU stalls it again after the restart")
    state["quarantine"] = None

    def load():
        try:
            encoder = load_encoder(config)
            encoder.encode(["warm up"])
            if quarantine is not None:
                quarantine.load(encoder.profile)
                state["quarantine"] = quarantine
            state["encoder"] = encoder
            scheduler.device = getattr(encoder, "device_name", config.device)
            log.info("model ready as %s (%sd, %s, %s)", config.alias, encoder.dimension,
                     getattr(encoder, "device_name", config.device), getattr(encoder, "precision", config.precision))
        except BaseException as exc:  # noqa: BLE001 - reported on /ready, the Pod never becomes ready
            state["failed"] = str(exc)
            log.error("model load failed: %s", exc, exc_info=exc)  # with the traceback

    beating = threading.Event()

    def heartbeat():
        log.info("heartbeat every %ss, batch stalled after %ss", config.heartbeat_seconds,
                 config.stall_seconds)
        while not beating.wait(config.heartbeat_seconds):
            active = state["quarantine"]
            scheduler.heartbeat(config.stall_seconds, scheduler.device, None if active is None else len(active))

    def deadline():
        """a batch over the deadline ends the process; the container restart frees the GPU."""
        log.info("batch deadline %ss: a longer batch restarts the server", config.deadline_seconds)
        while not beating.wait(min(1.0, config.deadline_seconds / 4)):
            running = scheduler.running
            if running is None:
                continue
            elapsed = time.monotonic() - running["begin"]
            if elapsed < config.deadline_seconds:
                continue
            with scheduler.condition:
                pending = len(scheduler.heap)
            state["stalled"] = True
            log.error("batch deadline exceeded running_ms=%d running_rows=%d running_tokens=%d pending_batches=%d "
                      "device=%s; exiting so the container restarts", elapsed * 1000, running["rows"],
                      running["tokens"], pending, scheduler.device)
            rows = list(running.get("fingerprints") or ())
            if quarantine is not None and rows:
                # before exiting; a failed write never prevents the restart
                try:
                    quarantine.add(rows)
                    log.error("quarantined rows=%d file=%s", len(rows), quarantine.path)
                except Exception as exc:  # noqa: BLE001
                    log.error("quarantine file=%s not written: %s: %s", quarantine.path, type(exc).__name__, exc)
            for handler in logging.getLogger().handlers + log.handlers:
                handler.flush()
            abort(70)
            return

    @asynccontextmanager
    async def lifespan(_app):
        threading.Thread(target=load, daemon=True).start()
        if config.heartbeat_seconds > 0:
            threading.Thread(target=heartbeat, name="embedding-heartbeat", daemon=True).start()
        if config.deadline_seconds > 0:
            threading.Thread(target=deadline, name="embedding-deadline", daemon=True).start()
        yield
        beating.set()
        scheduler.stop()

    app = FastAPI(docs_url=None, redoc_url=None, openapi_url=None, lifespan=lifespan)

    def authorized(request):
        if config.token is None:
            return True
        header = request.headers.get("authorization", "")
        presented = header[7:] if header.startswith("Bearer ") else ""
        return hmac.compare_digest(presented.encode(), config.token.encode())

    @app.get("/health")
    async def health():
        if state["stalled"]:
            return JSONResponse({"status": "stalled"}, status_code=503)
        return {"status": "ok"}

    @app.get("/ready")
    async def ready():
        if state["stalled"]:
            return JSONResponse({"status": "stalled"}, status_code=503)
        if state["encoder"] is not None:
            return {"status": "ready"}
        if state["failed"]:
            # the reason code only (e.g. MODEL_EXPORT_FAILED), never the full message
            reason = state["failed"].split(":", 1)[0].strip()[:64]
            return JSONResponse({"status": "failed", "reason": reason}, status_code=503)
        return JSONResponse({"status": "loading"}, status_code=503)

    @app.get("/v1/models")
    async def models(request: Request):
        if not authorized(request):
            return error(401, "invalid_api_key", "invalid or missing Bearer token")
        encoder = state["encoder"]
        if encoder is None:
            return error(503, "model_loading", "the model is loading")
        return {"object": "list", "data": [{
            "id": config.alias, "object": "model", "created": 0, "owned_by": "codegraph",
            "embeddingProfile": encoder.profile, "dimension": encoder.dimension,
            "max_model_len": config.max_tokens, "truncatesInput": True}]}

    def rejected(status, code, message, started):
        # every rejected request is logged with its code (never the input text)
        log.warning("embeddings rejected status=%d code=%s ms=%d", status, code, (time.monotonic() - started) * 1000)
        return error(status, code, message)

    @app.post("/v1/embeddings")
    async def embeddings(request: Request):
        started = time.monotonic()
        if not authorized(request):
            return rejected(401, "invalid_api_key", "invalid or missing Bearer token", started)
        encoder = state["encoder"]
        if encoder is None:
            return rejected(503, "model_loading", "the model is loading", started)
        raw = await request.body()
        if len(raw) > config.max_bytes:
            return rejected(413, "request_too_large", f"request over {config.max_bytes} bytes", started)
        try:
            body = json.loads(raw)
        except ValueError:
            return rejected(400, "invalid_json", "the body is not JSON", started)
        if not isinstance(body, dict):
            return rejected(400, "invalid_request", "the body is not an object", started)
        if body.get("model") != config.alias:
            return rejected(404, "model_not_found", f"the model {body.get('model')!r} does not exist", started)
        if body.get("encoding_format", "float") != "float":
            return rejected(400, "invalid_encoding_format", "only encoding_format float is supported", started)
        if body.get("dimensions") is not None:
            return rejected(400, "invalid_dimensions", "dimensions is not supported", started)
        texts = body.get("input", started)
        if isinstance(texts, str):
            texts = [texts]
        if not isinstance(texts, list) or not texts or not all(isinstance(t, str) for t in texts):
            return rejected(400, "invalid_input", "input must be a string or a non-empty list of strings", started)
        if len(texts) > config.max_inputs:
            return rejected(400, "too_many_inputs", f"at most {config.max_inputs} inputs", started)
        if any(not t for t in texts):
            return rejected(400, "invalid_input", "inputs must not be empty", started)
        requested = request.headers.get("x-codegraph-embedding-priority", "").strip().lower()
        if requested not in ("", "interactive", "bulk"):
            return rejected(400, "invalid_priority", "X-Codegraph-Embedding-Priority is interactive or bulk", started)
        interactive = requested == "interactive" or (not requested and len(texts) <= config.interactive_inputs)
        loop = asyncio.get_running_loop()
        if hasattr(encoder, "plan") and state["quarantine"] is not None:
            units, result = await loop.run_in_executor(None, lambda: encoder.plan(texts, quarantined=state["quarantine"]))
        elif hasattr(encoder, "plan"):
            units, result = await loop.run_in_executor(None, encoder.plan, texts)
        else:  # an encoder without batches (tests): the whole request is one unit
            box = {}
            units, result = [lambda: box.update(value=encoder.encode(texts))], lambda: box["value"]
        done = loop.create_future()

        def finished(error, first, inference):
            loop.call_soon_threadsafe(lambda: done.done() or done.set_result((error, first, inference)))

        scheduler.submit(0 if interactive else 1, units, finished)
        failure, first, inference = await done
        if failure is not None:
            log.error("embeddings failed inputs=%d chars=%d error=%s", len(texts), sum(map(len, texts)),
                      type(failure).__name__)
            raise failure
        vectors, tokens = result()
        timing = {"start": first if first is not None else time.monotonic()}
        # one line per request: shape, time waiting for the single inference worker,
        # inference time and the vectors that are not valid (non-finite or zero: an f16 overflow shows here)
        invalid = sum(1 for v in vectors if not v or not all(np.isfinite(v)) or not any(v))
        cpu_rows = sum(getattr(run, "rows", 0) for run in units if getattr(run, "cpu", False))
        log.info("embeddings inputs=%d tokens=%d longest_chars=%d queued_ms=%d infer_ms=%d invalid=%d priority=%s "
                 "cpu_rows=%d", len(texts), tokens, max(map(len, texts)), (timing["start"] - started) * 1000,
                 inference * 1000, invalid, "interactive" if interactive else "bulk", cpu_rows)
        if invalid:
            # never a 200 with NaN or zero vectors (NaN is not even valid JSON): the client sees a clear error
            log.warning("embeddings returned %d invalid vectors of %d (device %s, precision %s)", invalid, len(texts),
                        getattr(encoder, "device_name", config.device), getattr(encoder, "precision", config.precision))
            return error(500, "invalid_vectors", f"{invalid} of {len(texts)} vectors are not finite or are zero")
        return {"object": "list", "model": config.alias,
                "data": [{"object": "embedding", "index": i, "embedding": v} for i, v in enumerate(vectors)],
                "usage": {"prompt_tokens": tokens, "total_tokens": tokens}}

    return app


def main():
    import uvicorn
    logging.basicConfig(level=logging.INFO, format="%(asctime)s %(levelname)s %(name)s: %(message)s")
    config = Config()
    host, _, port = setting("CODEGRAPH_EMBEDDING_LISTEN", "0.0.0.0:8000").rpartition(":")
    uvicorn.run(create_app(config, load_model), host=host, port=int(port), workers=1,
                access_log=False, proxy_headers=False, timeout_keep_alive=75)


if __name__ == "__main__":
    main()
