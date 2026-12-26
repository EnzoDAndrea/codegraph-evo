// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
// SPDX-License-Identifier: Apache-2.0

//! `codegraph-embedding`: the OpenAI embeddings API
//! over the in-process ONNX engine, for installations without a GPU and native on macOS.
//! One model under one alias; the vectors are those of the in-process engine.
//!
//! Environment:
//! - `CODEGRAPH_EMBEDDING_MODEL`: alias served (default `embeddings_small`)
//! - `CODEGRAPH_EMBEDDING_ENGINE_MODEL`: model behind the alias (default `jina-code-v2`)
//! - `CODEGRAPH_EMBEDDING_LISTEN`: address (default `0.0.0.0:8000`)
//! - `CODEGRAPH_EMBEDDING_TOKEN_FILE`: Bearer token required when set
//! - `CODEGRAPH_EMBEDDING_MAX_INPUTS` (default 256), `CODEGRAPH_EMBEDDING_MAX_BYTES`
//!   (default 8 MiB): limits of one request
//! - `CODEGRAPH_EMBEDDING_CONCURRENCY`: batches embedded at once (default 1; ONNX Runtime
//!   already uses every core for one batch)
//! - `CODEGRAPH_EMBEDDING_CACHE_DIR`: model files (default `~/.codegraph/fastembed_cache`)
//! - `CODEGRAPH_EMBEDDING_INTERACTIVE_MAX_INPUTS` (default 2): requests with at most this many
//!   inputs are interactive: they use a lane of their own and never
//!   wait for the permits of indexing batches. Header `X-Codegraph-Embedding-Priority:
//!   interactive|bulk` overrides the size rule.

use codegraph_memory::{CodeGraphEmbeddingModel, VectorEngine};
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::{Bytes, Incoming};
use hyper::{Method, Request, Response, StatusCode};
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use tokio::sync::Semaphore;

struct Config {
    alias: String,
    model: CodeGraphEmbeddingModel,
    listen: SocketAddr,
    token: Option<String>,
    max_inputs: usize,
    max_bytes: usize,
    cache_dir: PathBuf,
    interactive_inputs: usize,
}

struct State {
    config: Config,
    engine: OnceLock<Arc<VectorEngine>>,
    permits: Semaphore,
    /// the interactive lane (queries), apart from the bulk permits
    interactive: Semaphore,
}

#[derive(Debug, PartialEq, Eq)]
enum Lane {
    Interactive,
    Bulk,
}

/// the header decides when present, otherwise the number of inputs.
fn lane(header: Option<&str>, inputs: usize, interactive_inputs: usize) -> std::result::Result<Lane, ()> {
    match header.map(|h| h.trim().to_ascii_lowercase()).as_deref() {
        None | Some("") => Ok(if inputs <= interactive_inputs { Lane::Interactive } else { Lane::Bulk }),
        Some("interactive") => Ok(Lane::Interactive),
        Some("bulk") => Ok(Lane::Bulk),
        Some(_) => Err(()),
    }
}

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

fn config() -> Result<(Config, usize), String> {
    let model = match env("CODEGRAPH_EMBEDDING_ENGINE_MODEL").as_deref().unwrap_or("jina-code-v2") {
        "jina-code-v2" => CodeGraphEmbeddingModel::JinaCodeV2,
        "bge-small" => CodeGraphEmbeddingModel::BgeSmall,
        "granite-97m" => CodeGraphEmbeddingModel::Granite97mMultilingualR2,
        other => return Err(format!("unknown CODEGRAPH_EMBEDDING_ENGINE_MODEL {other}")),
    };
    let token = match env("CODEGRAPH_EMBEDDING_TOKEN_FILE") {
        Some(path) => Some(std::fs::read_to_string(&path).map_err(|e| format!("token file: {e}"))?.trim().to_owned()),
        None => None,
    };
    let number = |name: &str, default: usize| -> Result<usize, String> {
        env(name).map_or(Ok(default), |v| v.parse().map_err(|_| format!("{name} is not a number")))
    };
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
    Ok((
        Config {
            alias: env("CODEGRAPH_EMBEDDING_MODEL").unwrap_or_else(|| "embeddings_small".into()),
            model,
            listen: env("CODEGRAPH_EMBEDDING_LISTEN")
                .unwrap_or_else(|| "0.0.0.0:8000".into())
                .parse()
                .map_err(|e| format!("CODEGRAPH_EMBEDDING_LISTEN: {e}"))?,
            token,
            max_inputs: number("CODEGRAPH_EMBEDDING_MAX_INPUTS", 256)?,
            max_bytes: number("CODEGRAPH_EMBEDDING_MAX_BYTES", 8 << 20)?,
            cache_dir: env("CODEGRAPH_EMBEDDING_CACHE_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from(home).join(".codegraph").join("fastembed_cache")),
            interactive_inputs: number("CODEGRAPH_EMBEDDING_INTERACTIVE_MAX_INPUTS", 2)?,
        },
        number("CODEGRAPH_EMBEDDING_CONCURRENCY", 1)?.max(1),
    ))
}

fn reply(status: StatusCode, body: Value) -> Response<Full<Bytes>> {
    Response::builder()
        .status(status)
        .header("Content-Type", "application/json")
        .body(Full::new(Bytes::from(body.to_string())))
        .unwrap()
}

/// OpenAI error object.
fn error(status: StatusCode, code: &str, message: &str) -> Response<Full<Bytes>> {
    let kind = if status == StatusCode::UNAUTHORIZED { "authentication_error" } else { "invalid_request_error" };
    reply(status, json!({"error": {"message": message, "type": kind, "param": null, "code": code}}))
}

/// Constant-time comparison of the presented token.
fn authorized(state: &State, request: &Request<Incoming>) -> bool {
    let Some(expected) = &state.config.token else { return true };
    let presented = request
        .headers()
        .get("Authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("");
    presented.len() == expected.len()
        && presented.bytes().zip(expected.bytes()).fold(0u8, |acc, (a, b)| acc | (a ^ b)) == 0
}

async fn handle(state: Arc<State>, request: Request<Incoming>) -> Result<Response<Full<Bytes>>, hyper::Error> {
    let path = request.uri().path().to_owned();
    match (request.method(), path.as_str()) {
        (&Method::GET, "/health") => return Ok(reply(StatusCode::OK, json!({"status": "ok"}))),
        (&Method::GET, "/ready") => {
            return Ok(match state.engine.get() {
                Some(_) => reply(StatusCode::OK, json!({"status": "ready"})),
                None => reply(StatusCode::SERVICE_UNAVAILABLE, json!({"status": "loading"})),
            })
        }
        _ => {}
    }
    if !authorized(&state, &request) {
        return Ok(error(StatusCode::UNAUTHORIZED, "invalid_api_key", "invalid or missing Bearer token"));
    }
    let Some(engine) = state.engine.get().cloned() else {
        return Ok(error(StatusCode::SERVICE_UNAVAILABLE, "model_loading", "the model is loading"));
    };
    match (request.method(), path.as_str()) {
        (&Method::GET, "/v1/models") => Ok(reply(StatusCode::OK, models_body(&state.config.alias, &engine))),
        (&Method::POST, "/v1/embeddings") => embeddings(state, engine, request).await,
        _ => Ok(error(StatusCode::NOT_FOUND, "not_found", "unknown route")),
    }
}

/// `GET /v1/models`: the alias with its profile, dimension and the model context in
/// tokens as `max_model_len`, as vLLM reports it, so that clients size their child blocks on CPU
/// too; `truncatesInput`: the tokenizer truncates a longer input (on the right) instead of
/// rejecting it, so clients send inputs unchanged (no `/tokenize` here).
fn models_body(alias: &str, engine: &VectorEngine) -> Value {
    json!({"object": "list", "data": [{
        "id": alias, "object": "model", "created": 0, "owned_by": "codegraph",
        "embeddingProfile": engine.profile_digest(), "dimension": engine.dimension(),
        "max_model_len": engine.context_tokens(), "truncatesInput": true
    }]})
}

async fn embeddings(
    state: Arc<State>,
    engine: Arc<VectorEngine>,
    request: Request<Incoming>,
) -> Result<Response<Full<Bytes>>, hyper::Error> {
    let request_priority = request
        .headers()
        .get("x-codegraph-embedding-priority")
        .map(|v| v.to_str().unwrap_or("invalid").to_owned());
    let body = match Limited::new(request.into_body(), state.config.max_bytes).collect().await {
        Ok(body) => body.to_bytes(),
        Err(_) => return Ok(error(StatusCode::PAYLOAD_TOO_LARGE, "request_too_large", "request body too large")),
    };
    let Ok(body) = serde_json::from_slice::<Value>(&body) else {
        return Ok(error(StatusCode::BAD_REQUEST, "invalid_json", "the body is not JSON"));
    };
    if body["model"].as_str() != Some(state.config.alias.as_str()) {
        return Ok(error(StatusCode::NOT_FOUND, "model_not_found", "the model does not exist"));
    }
    if !matches!(body["encoding_format"].as_str(), None | Some("float")) {
        return Ok(error(StatusCode::BAD_REQUEST, "unsupported_encoding_format", "only float is supported"));
    }
    let texts: Vec<String> = match &body["input"] {
        Value::String(text) => vec![text.clone()],
        Value::Array(items) if !items.is_empty() => match items.iter().map(|i| i.as_str().map(str::to_owned)).collect() {
            Some(texts) => texts,
            None => return Ok(error(StatusCode::BAD_REQUEST, "invalid_input", "input must be strings (token arrays are not supported)")),
        },
        _ => return Ok(error(StatusCode::BAD_REQUEST, "invalid_input", "input must be a string or a non-empty list of strings")),
    };
    if texts.len() > state.config.max_inputs {
        return Ok(error(StatusCode::BAD_REQUEST, "too_many_inputs", "too many inputs in one request"));
    }
    let header = request_priority;
    let Ok(lane) = lane(header.as_deref(), texts.len(), state.config.interactive_inputs) else {
        return Ok(error(StatusCode::BAD_REQUEST, "invalid_priority", "X-Codegraph-Embedding-Priority is interactive or bulk"));
    };
    let permits = if lane == Lane::Interactive { &state.interactive } else { &state.permits };
    let Ok(_permit) = permits.acquire().await else {
        return Ok(error(StatusCode::SERVICE_UNAVAILABLE, "shutting_down", "the server is stopping"));
    };
    let result = tokio::task::spawn_blocking(move || {
        let refs: Vec<&str> = texts.iter().map(String::as_str).collect();
        engine.embed_batch_uncached(&refs)
    })
    .await;
    let vectors = match result {
        Ok(Ok(vectors)) => vectors,
        // no input text in logs or answers
        Ok(Err(e)) => {
            tracing::error!("embedding failed: {}", e.to_string().chars().take(200).collect::<String>());
            return Ok(error(StatusCode::INTERNAL_SERVER_ERROR, "embedding_failed", "embedding failed"));
        }
        Err(_) => return Ok(error(StatusCode::INTERNAL_SERVER_ERROR, "embedding_failed", "embedding failed")),
    };
    let data: Vec<Value> = vectors
        .into_iter()
        .enumerate()
        .map(|(index, embedding)| json!({"object": "embedding", "index": index, "embedding": embedding}))
        .collect();
    Ok(reply(
        StatusCode::OK,
        json!({"object": "list", "data": data, "model": state.config.alias,
               "usage": {"prompt_tokens": 0, "total_tokens": 0}}),
    ))
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt().with_writer(std::io::stderr).init();
    let (config, concurrency) = match config() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("codegraph-embedding: {e}");
            std::process::exit(2);
        }
    };
    let listener = match tokio::net::TcpListener::bind(config.listen).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("codegraph-embedding: cannot listen on {}: {e}", config.listen);
            std::process::exit(2);
        }
    };
    let state = Arc::new(State { config, engine: OnceLock::new(), permits: Semaphore::new(concurrency), interactive: Semaphore::new(1) });
    // load in the background: /health answers at once, /ready after a probe embedding
    let loader = Arc::clone(&state);
    tokio::task::spawn_blocking(move || {
        let engine = match VectorEngine::with_model(loader.config.cache_dir.clone(), loader.config.model) {
            Ok(engine) => engine,
            Err(e) => {
                eprintln!("codegraph-embedding: model load failed: {e}");
                std::process::exit(3);
            }
        };
        if let Err(e) = engine.embed_batch_uncached(&["probe"]) {
            eprintln!("codegraph-embedding: probe embedding failed: {e}");
            std::process::exit(3);
        }
        tracing::info!("model ready: {} as {} ({}d)", loader.config.model.display_name(), loader.config.alias, engine.dimension());
        let _ = loader.engine.set(Arc::new(engine));
    });
    tracing::info!("listening on {}", state.config.listen);
    loop {
        let Ok((stream, _)) = listener.accept().await else { continue };
        let state = Arc::clone(&state);
        tokio::spawn(async move {
            let service = hyper::service::service_fn(move |request| handle(Arc::clone(&state), request));
            let _ = hyper::server::conn::http1::Builder::new()
                .serve_connection(hyper_util::rt::TokioIo::new(stream), service)
                .await;
        });
    }
}
