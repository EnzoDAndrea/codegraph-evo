// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
// Added by CodeGraph Manager, 2026-10-25:.
// SPDX-License-Identifier: Apache-2.0

//! Client of the manager's internal memory API: memories of one space (a repository UUID or `global`)
//! persisted in PostgreSQL with pgvector. The manager is the single owner of the writes.

use crate::error::{MemoryError, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use std::time::Duration;

/// Where and as whom the engine reaches the memory service.
#[derive(Clone, Debug)]
pub struct RemoteConfig {
    /// Manager base URL, e.g. `http://manager-api:8081`.
    pub service_url: String,
    /// `global` or a repository UUID.
    pub space: String,
    /// HMAC token of the space.
    pub token: String,
    pub timeout: Duration,
}

impl RemoteConfig {
    /// From `CODEGRAPH_MEMORY_SERVICE_URL`, `CODEGRAPH_MEMORY_SPACE` and `CODEGRAPH_MEMORY_TOKEN`; `None`
    /// unless all three are set (the local RocksDB store is used then).
    pub fn from_env() -> Option<Self> {
        let get = |key: &str| std::env::var(key).ok().filter(|value| !value.trim().is_empty());
        Some(Self {
            service_url: get("CODEGRAPH_MEMORY_SERVICE_URL")?.trim_end_matches('/').to_owned(),
            space: get("CODEGRAPH_MEMORY_SPACE")?,
            token: get("CODEGRAPH_MEMORY_TOKEN")?,
            timeout: Duration::from_secs(10),
        })
    }
}

#[derive(Deserialize)]
pub(crate) struct Listed {
    pub version: u64,
    pub memories: Vec<ListedMemory>,
    pub vectors: Vec<ListedVector>,
}

#[derive(Deserialize)]
pub(crate) struct ListedMemory {
    #[serde(rename = "memoryId")]
    pub memory_id: String,
    pub body: Value,
}

#[derive(Deserialize)]
pub(crate) struct ListedVector {
    #[serde(rename = "memoryId")]
    pub memory_id: String,
    pub embedding: Vec<f32>,
}

pub(crate) struct RemoteClient {
    agent: ureq::Agent,
    base: String,
    token: String,
}

fn failure(error: ureq::Error) -> MemoryError {
    match error {
        ureq::Error::Status(code, _) => MemoryError::Other(format!("MEMORY_SERVICE_HTTP_{code}")),
        ureq::Error::Transport(_) => MemoryError::Other("MEMORY_SERVICE_UNAVAILABLE".into()),
    }
}

fn decode<T: serde::de::DeserializeOwned>(response: ureq::Response) -> Result<T> {
    response
        .into_json::<T>()
        .map_err(|_| MemoryError::Other("MEMORY_SERVICE_RESPONSE_INVALID".into()))
}

impl RemoteClient {
    pub(crate) fn new(config: &RemoteConfig) -> Self {
        Self {
            agent: ureq::AgentBuilder::new().timeout(config.timeout).build(),
            base: format!("{}/internal/v1/memory-spaces/{}/memories", config.service_url, config.space),
            token: config.token.clone(),
        }
    }

    fn request(&self, method: &str, path: &str) -> ureq::Request {
        self.agent.request(method, &format!("{}{}", self.base, path)).set("X-Memory-Token", &self.token)
    }

    /// Every memory of the space and the valid vectors of `profile` (all profiles when `None`).
    pub(crate) fn list(&self, profile: Option<&str>) -> Result<Listed> {
        let mut request = self.request("GET", "");
        if let Some(profile) = profile {
            request = request.query("profile", profile);
        }
        decode(request.call().map_err(failure)?)
    }

    pub(crate) fn version(&self) -> Result<u64> {
        let value: Value = decode(self.request("GET", "/version").call().map_err(failure)?)?;
        Ok(value["version"].as_u64().unwrap_or(0))
    }

    /// Write-through of one memory; the vector (when given) is stored for `profile`. Non-finite values
    /// travel as `null` and the service keeps such a vector out of the search.
    /// Returns the space version after the write.
    pub(crate) fn put(&self, id: &str, body: &Value, vector: Option<(&str, &[f32])>) -> Result<u64> {
        let mut payload = json!({ "body": body });
        if let Some((profile, values)) = vector {
            let embedding: Vec<Value> = values
                .iter()
                .map(|v| if v.is_finite() { json!(v) } else { Value::Null })
                .collect();
            payload["vector"] = json!({ "profile": profile, "dimension": values.len(), "embedding": embedding });
        }
        let value: Value = decode(self.request("PUT", &format!("/{id}")).send_json(payload).map_err(failure)?)?;
        Ok(value["version"].as_u64().unwrap_or(0))
    }

    /// Whether the memory existed, and the space version after the deletion.
    pub(crate) fn delete(&self, id: &str) -> Result<(bool, u64)> {
        let value: Value = decode(self.request("DELETE", &format!("/{id}")).call().map_err(failure)?)?;
        Ok((value["deleted"].as_bool().unwrap_or(false), value["version"].as_u64().unwrap_or(0)))
    }

    /// Exact cosine top-k of the service (pgvector), ties by id.
    pub(crate) fn search(&self, profile: &str, query: &[f32], limit: usize) -> Result<Vec<(String, f32)>> {
        let value: Value = decode(
            self.request("POST", "/semantic-search")
                .send_json(json!({ "profile": profile, "embedding": query, "limit": limit.clamp(1, 1000) }))
                .map_err(failure)?,
        )?;
        Ok(value["results"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|r| Some((r["memoryId"].as_str()?.to_owned(), r["similarity"].as_f64()? as f32)))
            .collect())
    }
}
