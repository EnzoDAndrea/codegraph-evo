// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
// SPDX-License-Identifier: Apache-2.0

//! semantic readiness of a query reader.
//!
//! The reader serves the graph of its generation at once; the vector engine is initialised in
//! the background and retried with a bounded backoff while the embedding service is missing,
//! slow or serves another profile. The current state, with an
//! explicit reason, is what `codegraph_get_index_status` reports;
//! one stderr line is written per transition of reason.

use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};

pub const EMBEDDING_UNAVAILABLE: &str = "EMBEDDING_UNAVAILABLE";
pub const EMBEDDING_PROFILE_MISMATCH: &str = "EMBEDDING_PROFILE_MISMATCH";
pub const EMBEDDING_STATUS_INCOMPLETE: &str = "EMBEDDING_STATUS_INCOMPLETE";
pub const EMBEDDING_COUNT_MISMATCH: &str = "EMBEDDING_COUNT_MISMATCH";
pub const INDEX_ACK_INCOMPATIBLE: &str = "INDEX_ACK_INCOMPATIBLE";
pub const EMBEDDING_RETRYING: &str = "EMBEDDING_RETRYING";

/// Delays after the 1st..5th failed attempt; every later failure waits [`BACKOFF_CAP_SECONDS`].
pub const BACKOFF_SECONDS: [u64; 5] = [2, 4, 8, 16, 32];
pub const BACKOFF_CAP_SECONDS: u64 = 60;

/// Delay before the next attempt after `failed_attempts` (>= 1) consecutive failures.
pub fn backoff_seconds(failed_attempts: u32) -> u64 {
    failed_attempts
        .checked_sub(1)
        .and_then(|index| BACKOFF_SECONDS.get(index as usize).copied())
        .unwrap_or(BACKOFF_CAP_SECONDS)
}

/// Semantic state of the served generation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SemanticState {
    /// `None` when semantic search is ready, graph-only, or not a query reader.
    pub reason: Option<&'static str>,
    pub detail: Option<String>,
    /// Failed attempts so far (retryable reasons only).
    pub attempts: u32,
    /// Seconds until the next attempt, when one is scheduled.
    pub next_attempt_seconds: Option<u64>,
}

pub type SharedSemanticState = Arc<Mutex<SemanticState>>;

impl SemanticState {
    pub fn pending() -> Self {
        Self { reason: Some(EMBEDDING_RETRYING), ..Self::default() }
    }

    pub fn terminal(reason: &'static str, detail: Option<String>) -> Self {
        Self { reason: Some(reason), detail, ..Self::default() }
    }

    /// `semanticReason`, `semanticDetail`, `semanticRetry` of the index status.
    pub fn status_fields(&self) -> [(&'static str, Value); 3] {
        let retry = match self.next_attempt_seconds {
            Some(seconds) => json!({"attempts": self.attempts, "nextAttemptSeconds": seconds}),
            None => Value::Null,
        };
        [
            ("semanticReason", json!(self.reason)),
            ("semanticDetail", json!(self.detail)),
            ("semanticRetry", retry),
        ]
    }
}

/// First ack field that makes the generation's vectors unusable for this reader, or `missing`.
pub fn ack_incompatibility(ack: Option<&Value>, generation: &Value, model: &str) -> Option<&'static str> {
    let Some(ack) = ack else { return Some("missing") };
    if ack["generation"] != *generation {
        Some("generation")
    } else if ack["model"] != model {
        Some("model")
    } else if ack["embedding"] != "complete" {
        Some("embedding")
    } else if ack["persistence"] != "complete" {
        Some("persistence")
    } else {
        None
    }
}

/// The leading error code of an engine error (`EMBEDDING_MODEL_UNKNOWN`, ...): never the free
/// text, which may carry URLs.
pub fn error_code(message: &str) -> String {
    message
        .split(|c: char| !(c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_'))
        .find(|token| {
            token.len() >= 3
                && token.contains('_')
                && token.starts_with(|c: char| c.is_ascii_uppercase())
                && !token.starts_with('_')
        })
        .unwrap_or(EMBEDDING_UNAVAILABLE)
        .to_owned()
}

/// Outcome of one attempt to make the generation semantic-ready.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Attempt {
    Ready { vectors: usize },
    Unavailable { detail: String },
    ProfileMismatch { expected: Option<String>, persisted: Option<String> },
    CountMismatch { expected: usize, loaded: usize },
}

/// One `READER_SEMANTIC_STATE` log line; digests only, never texts or credentials.
pub fn transition_line(outcome: &Attempt, attempt: u32, next_retry: Option<u64>) -> String {
    let retry = next_retry.map(|s| format!(" nextRetrySeconds={s}")).unwrap_or_default();
    match outcome {
        Attempt::Ready { vectors } => format!("READER_SEMANTIC_STATE reason=READY vectors={vectors} attempt={attempt}"),
        Attempt::Unavailable { detail } => {
            format!("READER_SEMANTIC_STATE reason={EMBEDDING_UNAVAILABLE} detail={detail} attempt={attempt}{retry}")
        }
        Attempt::ProfileMismatch { expected, persisted } => format!(
            "READER_SEMANTIC_STATE reason={EMBEDDING_PROFILE_MISMATCH} attempt={attempt}{retry} expectedProfile={} persistedProfile={}",
            expected.as_deref().unwrap_or("none"),
            persisted.as_deref().unwrap_or("none")
        ),
        Attempt::CountMismatch { expected, loaded } => format!(
            "READER_SEMANTIC_STATE reason={EMBEDDING_COUNT_MISMATCH} detail=expected={expected},loaded={loaded} attempt={attempt}"
        ),
    }
}

/// Line for a reason decided before any attempt (ack, embedding status).
pub fn terminal_line(state: &SemanticState) -> String {
    format!(
        "READER_SEMANTIC_STATE reason={} detail={}",
        state.reason.unwrap_or("READY"),
        state.detail.as_deref().unwrap_or("none")
    )
}

fn set(state: &SharedSemanticState, value: SemanticState) {
    if let Ok(mut current) = state.lock() {
        *current = value;
    }
}

/// Attempts until the generation is semantic-ready or a non-retryable reason is found.
/// `attempt`, `sleep` and `log` are injected so the policy is testable without a service.
pub async fn drive<A, AF, S, SF, L>(state: SharedSemanticState, mut attempt: A, mut sleep: S, mut log: L)
where
    A: FnMut() -> AF,
    AF: Future<Output = Attempt>,
    S: FnMut(Duration) -> SF,
    SF: Future<Output = ()>,
    L: FnMut(String),
{
    let mut failed = 0u32;
    let mut last_logged: Option<(&'static str, Option<String>)> = None;
    loop {
        let outcome = attempt().await;
        let (reason, detail) = match &outcome {
            Attempt::Ready { .. } => {
                set(&state, SemanticState::default());
                log(transition_line(&outcome, failed + 1, None));
                return;
            }
            Attempt::CountMismatch { expected, loaded } => {
                set(&state, SemanticState::terminal(EMBEDDING_COUNT_MISMATCH, Some(format!("expected={expected} loaded={loaded}"))));
                log(transition_line(&outcome, failed + 1, None));
                return;
            }
            Attempt::Unavailable { detail } => (EMBEDDING_UNAVAILABLE, Some(detail.clone())),
            Attempt::ProfileMismatch { .. } => (EMBEDDING_PROFILE_MISMATCH, None),
        };
        failed = failed.saturating_add(1);
        let delay = backoff_seconds(failed);
        set(&state, SemanticState { reason: Some(reason), detail: detail.clone(), attempts: failed, next_attempt_seconds: Some(delay) });
        if last_logged.as_ref() != Some(&(reason, detail.clone())) {
            log(transition_line(&outcome, failed, Some(delay)));
            last_logged = Some((reason, detail));
        }
        sleep(Duration::from_secs(delay)).await;
    }
}
