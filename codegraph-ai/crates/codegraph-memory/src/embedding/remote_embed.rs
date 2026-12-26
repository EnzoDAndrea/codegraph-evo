// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
// SPDX-License-Identifier: Apache-2.0

//! Embedding service client: the OpenAI embeddings API
//! (`POST /v1/embeddings`, `GET /v1/models`) of vLLM or `codegraph-embedding`, the
//! model named by its alias (`embeddings_small`).
//!
//! The vector profile is the server's identity (`embeddingProfile` of `/v1/models`, or
//! the configured `CODEGRAPH_EMBEDDING_PROFILE_ID` for servers without one), the alias,
//! the dimension and the task prefixes. Endpoints after the first are a fallback used
//! only when they serve the same profile; one serving another
//! profile is a configuration error, never a source of vectors.

use super::Embedder;
use crate::error::{MemoryError, Result};
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// After a failure an endpoint is skipped for this long, then tried again.
const COOLDOWN: Duration = Duration::from_secs(30);
/// tokens of the service context left to special tokens.
const SPECIAL_TOKENS: usize = 8;
/// seconds of one embedding request (5x the 120 s of 0.0.22).
pub const DEFAULT_TIMEOUT_SECS: u64 = 600;
/// tokens dropped per retry when a cut text re-tokenizes over the context.
const CUT_STEP: usize = 64;
/// input bytes of one request at most, below the 8 MiB body limit of `codegraph-embedding`.
const REQUEST_BYTES: usize = 4 << 20;
/// seconds an indexing batch keeps retrying transient failures.
pub const DEFAULT_RETRY_SECS: u64 = 300;
/// first wait after a transient failure, doubled up to `RETRY_MAX_WAIT`.
const RETRY_FIRST_WAIT: Duration = Duration::from_secs(1);
const RETRY_MAX_WAIT: Duration = Duration::from_secs(30);
/// a transient failure of an attempt that lasted this long means the service had accepted
/// the request and was restarted while computing it (deadline restart of): the window restarts.
const RETRY_RESET_AFTER: Duration = Duration::from_secs(30);
/// restarts of the window per chunk at most.
const RETRY_MAX_RESETS: usize = 4;

/// Selection of the embedding service (environment of reader/builder Pods).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteConfig {
    /// Ordered endpoints (`CODEGRAPH_EMBEDDING_URL`, comma separated): primary first.
    pub endpoints: Vec<String>,
    /// The alias the server serves (`EMBEDDING_MODEL`, e.g. `embeddings_small`).
    pub model: String,
    /// File holding the Bearer token (`CODEGRAPH_EMBEDDING_TOKEN_FILE`).
    pub token_file: Option<PathBuf>,
    /// Prefix of queries (`CODEGRAPH_EMBEDDING_QUERY_PREFIX`).
    pub query_prefix: String,
    /// Prefix of indexed documents (`CODEGRAPH_EMBEDDING_DOCUMENT_PREFIX`).
    pub document_prefix: String,
    /// Identity of server and model for servers without `embeddingProfile`
    /// (`CODEGRAPH_EMBEDDING_PROFILE_ID`, e.g. `vllm-0.31.0:jinaai/jina-code-embeddings-0.5b@<rev>:float32`).
    pub profile_id: Option<String>,
    /// Texts per request (`CODEGRAPH_EMBEDDING_BATCH`).
    pub batch: usize,
    /// Timeout of one request (`CODEGRAPH_EMBEDDING_TIMEOUT_SECS`, default 600 s; 120 s was too
    /// short for an integrated GPU serving 64 long texts behind a queue of concurrent requests).
    pub timeout: Duration,
    /// requests in flight during indexing (`CODEGRAPH_EMBEDDING_CONCURRENCY`, 1..=32, default 4).
    pub concurrency: usize,
    /// how long an indexing batch retries transient failures
    /// (`CODEGRAPH_EMBEDDING_RETRY_SECS`, default 300 s; 0 disables).
    pub retry: Duration,
    /// an attempt failing transiently after this long restarts the window
    /// (`RETRY_RESET_AFTER`; a field only for the tests).
    pub retry_reset_after: Duration,
    /// window restarts per chunk at most (`RETRY_MAX_RESETS`).
    pub retry_resets: usize,
}

impl RemoteConfig {
    /// The service selected by the environment for `model`; `None` without
    /// `CODEGRAPH_EMBEDDING_URL`.
    pub fn from_env(model: &str) -> Option<Self> {
        let var = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
        let endpoints: Vec<String> = var("CODEGRAPH_EMBEDDING_URL")?
            .split(',')
            .map(|u| u.trim().trim_end_matches('/').to_owned())
            .filter(|u| !u.is_empty())
            .collect();
        Some(Self {
            endpoints,
            model: model.to_owned(),
            token_file: var("CODEGRAPH_EMBEDDING_TOKEN_FILE").map(PathBuf::from),
            query_prefix: unescape(&var("CODEGRAPH_EMBEDDING_QUERY_PREFIX").unwrap_or_default()),
            document_prefix: unescape(&var("CODEGRAPH_EMBEDDING_DOCUMENT_PREFIX").unwrap_or_default()),
            profile_id: var("CODEGRAPH_EMBEDDING_PROFILE_ID"),
            batch: var("CODEGRAPH_EMBEDDING_BATCH").and_then(|v| v.parse().ok()).filter(|&b| b > 0).unwrap_or(64),
            timeout: Duration::from_secs(
                var("CODEGRAPH_EMBEDDING_TIMEOUT_SECS").and_then(|v| v.parse().ok()).unwrap_or(DEFAULT_TIMEOUT_SECS),
            ),
            concurrency: var("CODEGRAPH_EMBEDDING_CONCURRENCY").and_then(|v| v.parse().ok()).unwrap_or(4).clamp(1, 32),
            retry: Duration::from_secs(
                var("CODEGRAPH_EMBEDDING_RETRY_SECS").and_then(|v| v.parse().ok()).unwrap_or(DEFAULT_RETRY_SECS),
            ),
            retry_reset_after: RETRY_RESET_AFTER,
            retry_resets: RETRY_MAX_RESETS,
        })
    }
}

impl RemoteConfig {
    /// An alias with no service configured (`connect` fails with EMBEDDING_SERVICE_URL_REQUIRED).
    pub(crate) fn without_service(model: &str) -> Self {
        Self {
            endpoints: Vec::new(),
            model: model.to_owned(),
            token_file: None,
            query_prefix: String::new(),
            document_prefix: String::new(),
            profile_id: None,
            batch: 64,
            timeout: Duration::from_secs(DEFAULT_TIMEOUT_SECS),
            concurrency: 1,
            retry: Duration::from_secs(DEFAULT_RETRY_SECS),
            retry_reset_after: RETRY_RESET_AFTER,
            retry_resets: RETRY_MAX_RESETS,
        }
    }
}

/// `\n` in an environment value is a newline (prefixes end with one).
fn unescape(value: &str) -> String {
    value.replace("\\n", "\n")
}

#[derive(Debug)]
struct Endpoint {
    url: String,
    /// Profile verified against `/v1/models`; `None` until the endpoint answered.
    profile: Option<String>,
    /// the service context in tokens (`max_model_len` of `/v1/models`), when reported.
    context: Option<usize>,
    /// the service truncates over-context inputs itself (`truncatesInput`, `codegraph-embedding`).
    truncates: bool,
    failed_at: Option<Instant>,
}

/// Embedder backed by an OpenAI-compatible embedding service.
pub(crate) struct RemoteEmbedding {
    config: RemoteConfig,
    agent: ureq::Agent,
    token: Option<String>,
    endpoints: Mutex<Vec<Endpoint>>,
    profile: String,
    dimension: usize,
}

impl RemoteEmbedding {
    /// Verify the endpoints and fix the profile: every reachable endpoint must serve
    /// the alias with the same profile; at least one must be reachable.
    pub(crate) fn connect(config: RemoteConfig) -> Result<Self> {
        if config.endpoints.is_empty() {
            return Err(MemoryError::model("EMBEDDING_SERVICE_URL_REQUIRED: the alias needs CODEGRAPH_EMBEDDING_URL"));
        }
        let token = match &config.token_file {
            Some(path) => Some(
                std::fs::read_to_string(path)
                    .map_err(|e| MemoryError::model(format!("EMBEDDING_TOKEN_UNREADABLE: {e}")))?
                    .trim()
                    .to_owned(),
            ),
            None => None,
        };
        let agent = ureq::AgentBuilder::new().timeout(config.timeout).build();
        let mut this = Self {
            endpoints: Mutex::new(
                config.endpoints.iter().map(|url| Endpoint { url: url.clone(), profile: None, context: None, truncates: false, failed_at: None }).collect(),
            ),
            config,
            agent,
            token,
            profile: String::new(),
            dimension: 0,
        };
        let mut found: Option<(String, usize)> = None;
        let mut errors = Vec::new();
        for i in 0..this.config.endpoints.len() {
            let url = this.config.endpoints[i].clone();
            match this.identify(&url) {
                Ok((profile, dimension, context, truncates)) => {
                    if let Some((p, _)) = &found {
                        if *p != profile {
                            return Err(MemoryError::model(format!(
                                "EMBEDDING_PROFILE_MISMATCH: endpoint {} serves another vector profile",
                                i + 1
                            )));
                        }
                    }
                    found.get_or_insert((profile.clone(), dimension));
                    let endpoint = &mut this.endpoints.get_mut().unwrap()[i];
                    endpoint.profile = Some(profile);
                    endpoint.context = context;
                    endpoint.truncates = truncates;
                }
                Err(e) => {
                    if e.to_string().contains("EMBEDDING_MODEL_UNKNOWN") || e.to_string().contains("EMBEDDING_PROFILE_UNKNOWN") {
                        return Err(e);
                    }
                    this.endpoints.get_mut().unwrap()[i].failed_at = Some(Instant::now());
                    errors.push(format!("endpoint {}: {e}", i + 1));
                }
            }
        }
        let (profile, dimension) =
            found.ok_or_else(|| MemoryError::model(format!("EMBEDDING_UNAVAILABLE: {}", errors.join("; "))))?;
        this.profile = profile;
        this.dimension = dimension;
        log::info!("Embedding service ready (model {}, {}d)", this.config.model, dimension);
        Ok(this)
    }

    fn get(&self, url: &str) -> ureq::Request {
        let request = self.agent.get(url);
        match &self.token {
            Some(token) => request.set("Authorization", &format!("Bearer {token}")),
            None => request,
        }
    }

    fn post(&self, url: &str) -> ureq::Request {
        let request = self.agent.post(url);
        match &self.token {
            Some(token) => request.set("Authorization", &format!("Bearer {token}")),
            None => request,
        }
    }

    /// The profile, dimension, context (tokens) and server-side truncation served by `url` for
    /// the alias.
    fn identify(&self, url: &str) -> Result<(String, usize, Option<usize>, bool)> {
        let models: serde_json::Value = self
            .get(&format!("{url}/v1/models"))
            .call()
            .map_err(transport)?
            .into_json()
            .map_err(|e| MemoryError::embedding(format!("EMBEDDING_PROTOCOL: /v1/models: {e}")))?;
        let entry = models["data"]
            .as_array()
            .and_then(|data| data.iter().find(|m| m["id"].as_str() == Some(self.config.model.as_str())))
            .ok_or_else(|| MemoryError::model(format!("EMBEDDING_MODEL_UNKNOWN: {} not served", self.config.model)))?;
        let identity = entry["embeddingProfile"]
            .as_str()
            .map(str::to_owned)
            .or_else(|| self.config.profile_id.clone())
            .ok_or_else(|| {
                MemoryError::model("EMBEDDING_PROFILE_UNKNOWN: the server has no embeddingProfile; set CODEGRAPH_EMBEDDING_PROFILE_ID")
            })?;
        let probe = self.request(url, &["probe"])?;
        let dimension = probe[0].len();
        let mut hash = Sha256::new();
        for part in [
            "codegraph-remote-embedding-v1",
            &self.config.model,
            &identity,
            &dimension.to_string(),
            &self.config.query_prefix,
            &self.config.document_prefix,
        ] {
            hash.update((part.len() as u64).to_le_bytes());
            hash.update(part.as_bytes());
        }
        let context = entry["max_model_len"].as_u64().map(|c| c as usize);
        let truncates = entry["truncatesInput"].as_bool().unwrap_or(false);
        Ok((format!("{:x}", hash.finalize()), dimension, context, truncates))
    }

    /// One `POST /v1/embeddings` to `url`.
    fn request(&self, url: &str, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
        let body = serde_json::json!({"model": self.config.model, "input": texts, "encoding_format": "float"});
        let response: serde_json::Value = self
            .post(&format!("{url}/v1/embeddings"))
            .send_json(body)
            .map_err(transport)?
            .into_json()
            .map_err(|e| MemoryError::embedding(format!("EMBEDDING_PROTOCOL: {e}")))?;
        let data = response["data"]
            .as_array()
            .ok_or_else(|| MemoryError::embedding("EMBEDDING_PROTOCOL: no data"))?;
        let mut vectors: Vec<Option<Vec<f32>>> = vec![None; texts.len()];
        for (position, item) in data.iter().enumerate() {
            let index = item["index"].as_u64().map(|i| i as usize).unwrap_or(position);
            let vector: Vec<f32> = item["embedding"]
                .as_array()
                .ok_or_else(|| MemoryError::embedding("EMBEDDING_PROTOCOL: embedding is not a list"))?
                .iter()
                .map(|x| x.as_f64().map(|x| x as f32))
                .collect::<Option<_>>()
                .ok_or_else(|| MemoryError::embedding("EMBEDDING_PROTOCOL: non-numeric embedding"))?;
            match vectors.get_mut(index) {
                Some(slot @ None) => *slot = Some(vector),
                _ => return Err(MemoryError::embedding("EMBEDDING_PROTOCOL: bad index")),
            }
        }
        vectors
            .into_iter()
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| MemoryError::embedding("EMBEDDING_PROTOCOL: missing embeddings"))
    }

    /// each input within the service context. A text of at most
    /// `context - SPECIAL_TOKENS` bytes fits (a byte-level BPE makes at most one token per
    /// byte) and is not counted; a longer one is counted with `/tokenize` and, over the
    /// context, replaced by its leading tokens (`/detokenize`, without a trailing incomplete
    /// character), as the in-process tokenizers truncate on the right.
    fn fit(&self, url: &str, context: Option<usize>, texts: &[&str]) -> Result<Vec<String>> {
        let Some(context) = context else {
            return Ok(texts.iter().map(|t| (*t).to_owned()).collect());
        };
        let limit = context.saturating_sub(SPECIAL_TOKENS);
        let mut out = Vec::with_capacity(texts.len());
        for text in texts {
            if text.len() <= limit {
                out.push((*text).to_owned());
                continue;
            }
            let tokens = self.tokenize(url, text)?;
            if tokens.len() <= limit {
                out.push((*text).to_owned());
                continue;
            }
            let mut keep = limit;
            let cut = loop {
                if keep == 0 {
                    return Err(MemoryError::embedding("EMBEDDING_PROTOCOL: no token prefix fits the context"));
                }
                let prefix = self.detokenize(url, &tokens[..keep])?;
                let prefix = prefix.trim_end_matches('\u{FFFD}').to_owned();
                if self.tokenize(url, &prefix)?.len() <= limit {
                    break prefix;
                }
                keep = keep.saturating_sub(CUT_STEP);
            };
            log::debug!("embedding input of {} tokens cut to {} bytes", tokens.len(), cut.len());
            out.push(cut);
        }
        Ok(out)
    }

    /// The token ids of `text` (`POST /tokenize`).
    fn tokenize(&self, url: &str, text: &str) -> Result<Vec<serde_json::Value>> {
        let response: serde_json::Value = self
            .post(&format!("{url}/tokenize"))
            .send_json(serde_json::json!({"model": self.config.model, "prompt": text}))
            .map_err(transport)?
            .into_json()
            .map_err(|e| MemoryError::embedding(format!("EMBEDDING_PROTOCOL: /tokenize: {e}")))?;
        response["tokens"]
            .as_array()
            .cloned()
            .ok_or_else(|| MemoryError::embedding("EMBEDDING_PROTOCOL: /tokenize without tokens"))
    }

    /// The text of `tokens` (`POST /detokenize`).
    fn detokenize(&self, url: &str, tokens: &[serde_json::Value]) -> Result<String> {
        let response: serde_json::Value = self
            .post(&format!("{url}/detokenize"))
            .send_json(serde_json::json!({"model": self.config.model, "tokens": tokens}))
            .map_err(transport)?
            .into_json()
            .map_err(|e| MemoryError::embedding(format!("EMBEDDING_PROTOCOL: /detokenize: {e}")))?;
        response["prompt"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| MemoryError::embedding("EMBEDDING_PROTOCOL: /detokenize without prompt"))
    }

    /// Embed with the first usable endpoint of the profile, in order; `retry`: indexing texts
    /// retry transient failures, queries never.
    fn embed_prefixed(&self, prefix: &str, texts: &[&str], retry: bool) -> Result<Vec<Vec<f32>>> {
        let owned: Vec<String> = texts.iter().map(|t| format!("{prefix}{t}")).collect();
        let mut out = Vec::with_capacity(texts.len());
        let mut start = 0;
        while start < owned.len() {
            // at most `batch` texts and REQUEST_BYTES input bytes, at least one text
            let mut end = start + 1;
            let mut bytes = owned[start].len();
            while end < owned.len() && end - start < self.config.batch && bytes + owned[end].len() <= REQUEST_BYTES {
                bytes += owned[end].len();
                end += 1;
            }
            let refs: Vec<&str> = owned[start..end].iter().map(String::as_str).collect();
            out.extend(if retry { self.embed_chunk_retrying(&refs)? } else { self.embed_chunk(&refs)? });
            start = end;
        }
        Ok(out)
    }

    /// `embed_chunk` again after a transient failure of every endpoint, waiting
    /// 1 s, 2 s, 4 s … (at most 30 s) while the time since the first failure is within `config.retry`.
    /// a transient failure after an attempt of at least `config.retry_reset_after` (the
    /// service restarted while computing) starts the window again, at most `config.retry_resets` times.
    fn embed_chunk_retrying(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
        let mut first: Option<Instant> = None;
        let mut wait = RETRY_FIRST_WAIT;
        let mut retries = 0usize;
        let mut resets = 0usize;
        loop {
            let attempt = Instant::now();
            match self.embed_chunk(texts) {
                Ok(vectors) => {
                    if retries > 0 {
                        log::info!("embedding recovered after {retries} retries");
                    }
                    return Ok(vectors);
                }
                Err(e) if transient(&e) => {
                    let lasted = attempt.elapsed();
                    if first.is_some()
                        && !self.config.retry.is_zero()
                        && lasted >= self.config.retry_reset_after
                        && resets < self.config.retry_resets
                    {
                        resets += 1;
                        first = None;
                        wait = RETRY_FIRST_WAIT;
                        log::warn!(
                            "embedding service interrupted after {} s: retry window restarts ({resets}/{})",
                            lasted.as_secs(),
                            self.config.retry_resets
                        );
                    }
                    let since = first.get_or_insert_with(Instant::now).elapsed();
                    if since >= self.config.retry {
                        return Err(e);
                    }
                    let pause = wait.min(self.config.retry - since);
                    log::warn!(
                        "embedding transient failure: retry in {} s ({}/{} s): {e}",
                        pause.as_secs_f32(),
                        since.as_secs(),
                        self.config.retry.as_secs()
                    );
                    std::thread::sleep(pause);
                    wait = (wait * 2).min(RETRY_MAX_WAIT);
                    retries += 1;
                }
                Err(e) => return Err(e),
            }
        }
    }

    fn embed_chunk(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
        let count = self.endpoints.lock().unwrap().len();
        let mut last = None;
        for i in 0..count {
            let (url, profile, mut context, mut truncates, cooling) = {
                let endpoints = self.endpoints.lock().unwrap();
                let e = &endpoints[i];
                (e.url.clone(), e.profile.clone(), e.context, e.truncates, e.failed_at.is_some_and(|t| t.elapsed() < COOLDOWN))
            };
            // the last endpoint is tried even while cooling: better an attempt than none
            if cooling && i + 1 < count {
                continue;
            }
            if profile.is_none() {
                match self.identify(&url) {
                    Ok((p, _, c, t)) if p == self.profile => {
                        let mut endpoints = self.endpoints.lock().unwrap();
                        endpoints[i].profile = Some(p);
                        endpoints[i].context = c;
                        endpoints[i].truncates = t;
                        context = c;
                        truncates = t;
                    }
                    Ok(_) => {
                        log::error!("embedding endpoint {} serves another vector profile: not used", i + 1);
                        self.endpoints.lock().unwrap()[i].failed_at = Some(Instant::now());
                        continue;
                    }
                    Err(e) => {
                        self.endpoints.lock().unwrap()[i].failed_at = Some(Instant::now());
                        last = Some(e);
                        continue;
                    }
                }
            }
            // a server that truncates in its own tokenizer gets the texts unchanged
            let fitted = match self.fit(&url, context.filter(|_| !truncates), texts) {
                Ok(fitted) => fitted,
                Err(e) => {
                    last = Some(e);
                    self.endpoints.lock().unwrap()[i].failed_at = Some(Instant::now());
                    log::warn!("embedding endpoint {} failed; trying the next one of the same profile", i + 1);
                    continue;
                }
            };
            let fitted: Vec<&str> = fitted.iter().map(String::as_str).collect();
            // one line per request (endpoint, texts, bytes, time, outcome; never the text)
            let started = Instant::now();
            let bytes: usize = fitted.iter().map(|t| t.len()).sum();
            let result = self.request(&url, &fitted);
            let elapsed_ms = started.elapsed().as_millis();
            match &result {
                Ok(vectors) => log::info!(
                    "embedding request endpoint={} texts={} bytes={} ms={} outcome=ok vectors={}",
                    i + 1, fitted.len(), bytes, elapsed_ms, vectors.len()
                ),
                Err(e) => log::warn!(
                    "embedding request endpoint={} texts={} bytes={} ms={} outcome=error error={}",
                    i + 1, fitted.len(), bytes, elapsed_ms, e
                ),
            }
            match result {
                Ok(vectors) if vectors.iter().all(|v| v.len() == self.dimension) => {
                    let mut endpoints = self.endpoints.lock().unwrap();
                    if endpoints[i].failed_at.take().is_some() || i > 0 {
                        log::info!("embedding served by endpoint {}", i + 1);
                    }
                    return Ok(vectors);
                }
                Ok(_) => last = Some(MemoryError::embedding("EMBEDDING_PROTOCOL: dimension changed")),
                Err(e) => last = Some(e),
            }
            self.endpoints.lock().unwrap()[i].failed_at = Some(Instant::now());
            log::warn!(
                "embedding endpoint {} failed ({}); trying the next one of the same profile",
                i + 1,
                last.as_ref().map(|e| e.to_string()).unwrap_or_default()
            );
        }
        Err(MemoryError::embedding(format!(
            "EMBEDDING_UNAVAILABLE: {}",
            last.map(|e| e.to_string()).unwrap_or_else(|| "no endpoint".into())
        )))
    }
}

/// a failure that can pass by itself (name resolution, connection, reset or timeout,
/// an overloaded or restarting service); never a request the service refuses or a protocol error.
fn transient(error: &MemoryError) -> bool {
    let text = error.to_string();
    ["EMBEDDING_TRANSPORT: Dns Failed", "EMBEDDING_TRANSPORT: Connection Failed", "EMBEDDING_TRANSPORT: Network Error"]
        .iter()
        .chain(["EMBEDDING_HTTP_429", "EMBEDDING_HTTP_502", "EMBEDDING_HTTP_503", "EMBEDDING_HTTP_504"].iter())
        .any(|code| text.contains(code))
}

/// Transport and HTTP errors without request bodies (no source text in logs).
fn transport(error: ureq::Error) -> MemoryError {
    match error {
        ureq::Error::Status(404, _) => MemoryError::model("EMBEDDING_MODEL_UNKNOWN: 404"),
        ureq::Error::Status(code, _) => MemoryError::embedding(format!("EMBEDDING_HTTP_{code}")),
        ureq::Error::Transport(t) => MemoryError::embedding(format!("EMBEDDING_TRANSPORT: {}", t.kind())),
    }
}

impl Embedder for RemoteEmbedding {
    fn max_concurrency(&self) -> usize {
        self.config.concurrency
    }

    fn embed(&self, text: &str) -> Result<Vec<f32>> {
        Ok(self.embed_prefixed(&self.config.document_prefix, &[text], true)?.remove(0))
    }

    fn embed_batch(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        self.embed_prefixed(&self.config.document_prefix, texts, true)
    }

    fn embed_query(&self, text: &str) -> Result<Vec<f32>> {
        Ok(self.embed_prefixed(&self.config.query_prefix, &[text], false)?.remove(0))
    }

    fn dimension(&self) -> usize {
        self.dimension
    }

    fn model_name(&self) -> &str {
        &self.config.model
    }

    fn profile_digest(&self) -> Option<&str> {
        Some(&self.profile)
    }

    /// the smallest context reported by the endpoints of the profile.
    fn context_tokens(&self) -> Option<usize> {
        self.endpoints.lock().unwrap().iter().filter_map(|e| e.context).min()
    }
}
