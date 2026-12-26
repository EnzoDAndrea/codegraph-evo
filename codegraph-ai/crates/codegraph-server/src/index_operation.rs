// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
use codegraph::storage::BatchOperation;
use codegraph::{NamespacedBackend, RocksDBBackend, StorageBackend};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs::{File, OpenOptions};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

pub fn valid_operation_id(value: &str) -> bool {
    value.len() == 36 && value.bytes().enumerate().all(|(position, byte)| {
        if [8, 13, 18, 23].contains(&position) {
            byte == b'-'
        } else {
            byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)
        }
    })
}

fn open_publish_lock(root: &Path) -> Result<File, &'static str> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(0x20000);
    }
    let path = root.join(".publish.lock");
    match options.open(&path) {
        Ok(file) => Ok(file),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            options.write(true).create(true).open(&path).map_err(|_| "INDEX_LOCK_UNAVAILABLE")
        }
        Err(_) => Err("INDEX_LOCK_UNAVAILABLE"),
    }
}

/// the startup lock is awaited for a bounded time, never forever and never silently.
pub fn publish_lock(root: &Path) -> Result<File, &'static str> {
    publish_lock_within(root, lock_wait())
}

/// `CODEGRAPH_INDEX_LOCK_WAIT_SECONDS`, else 120 s (1800 s when managed: the manager holds the same lock while it
/// publishes a workspace).
pub fn lock_wait() -> std::time::Duration {
    let default = if std::env::var("CODEGRAPH_MANAGED_INDEX").as_deref() == Ok("true") { 1800 } else { 120 };
    let seconds = std::env::var("CODEGRAPH_INDEX_LOCK_WAIT_SECONDS").ok()
        .and_then(|value| value.trim().parse::<u64>().ok()).unwrap_or(default);
    std::time::Duration::from_secs(seconds)
}

pub fn publish_lock_within(root: &Path, wait: std::time::Duration) -> Result<File, &'static str> {
    let file = open_publish_lock(root)?;
    let deadline = std::time::Instant::now() + wait;
    let mut announced = false;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(std::fs::TryLockError::WouldBlock) => {}
            Err(_) => return Err("INDEX_LOCK_UNAVAILABLE"),
        }
        if !announced {
            eprintln!("INDEX_LOCK_WAIT path={} timeout_seconds={}", root.join(".publish.lock").display(), wait.as_secs());
            announced = true;
        }
        if std::time::Instant::now() >= deadline {
            eprintln!("INDEX_LOCK_BUSY path={}", root.join(".publish.lock").display());
            return Err("INDEX_LOCK_BUSY");
        }
        std::thread::sleep(std::time::Duration::from_millis(200).min(wait));
    }
}

pub fn quiesce_pending() -> bool {
    Path::new("/signals/quiesce-request").exists()
}


pub fn check_interruption() -> Result<(), &'static str> {
    if quiesce_pending() { Err("INDEX_INTERRUPTED_BY_PUBLICATION") } else { Ok(()) }
}

/// Controlled acceptance barrier. Only the isolated verification deployment
/// configures this directory; ordinary deployments have no barrier.
pub async fn verification_barrier(phase: &str) -> Result<(), &'static str> {
    let Some(root) = std::env::var_os("CODEGRAPH_VERIFY_BARRIER_DIR") else { return Ok(()); };
    let root = std::path::PathBuf::from(root);
    if !root.join(format!("{phase}.hold")).exists() { return Ok(()); }
    std::fs::write(root.join(format!("{phase}.arrived")), b"arrived").map_err(|_| "INDEX_PERSISTENCE_FAILED")?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while !root.join(format!("{phase}.release")).exists() {
        check_interruption()?;
        if std::time::Instant::now() >= deadline { return Err("INDEX_FAILED"); }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    Ok(())
}

pub fn try_mutation_lock(root: &Path) -> Result<File, &'static str> {
    if quiesce_pending() {
        return Err("INDEX_BUSY");
    }
    let guard = try_publish_lock(root)?;
    if quiesce_pending() {
        return Err("INDEX_BUSY");
    }
    Ok(guard)
}

pub async fn mutation_lock(root: &Path) -> Result<File, &'static str> {
    loop {
        match try_mutation_lock(root) {
            Err("INDEX_BUSY") if !quiesce_pending() => {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            result => return result,
        }
    }
}

pub fn try_publish_lock(root: &Path) -> Result<File, &'static str> {
    let file = open_publish_lock(root)?;
    file.try_lock().map_err(|error| match error {
        std::fs::TryLockError::WouldBlock => "INDEX_BUSY",
        _ => "INDEX_LOCK_UNAVAILABLE",
    })?;
    Ok(file)
}

/// Models an index operation may request; `embeddings_small` is the alias served by the
/// embedding service.
pub const INDEX_MODELS: [&str; 5] = ["graph-only", "bge-small", "jina-code-v2", "granite-97m", "embeddings_small"];

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct IndexOperationJournal {
    pub operation_id: String,
    pub attempt: u32,
    pub scope: String,
    pub mode: String,
    pub expected_model: String,
    pub snapshots: Vec<OperationSnapshot>,
    pub status: String,
    pub owner_pid: u32,
    pub owner_start_ticks: Option<u64>,
    pub events: Vec<Value>,
    pub ack: Option<Value>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OperationSnapshot {
    pub repository_id: String,
    pub job_id: String,
    pub publish_generation: u64,
    pub commit_sha: Option<String>,
    pub tree_digest: String,
}

impl OperationSnapshot {
    pub fn valid(&self) -> bool {
        fn hex(value: &str) -> bool {
            value.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        }
        valid_operation_id(&self.repository_id) && valid_operation_id(&self.job_id)
            && self.publish_generation > 0 && self.tree_digest.len() == 64 && hex(&self.tree_digest)
            && self.commit_sha.as_ref().is_none_or(|sha| [40, 64].contains(&sha.len()) && hex(sha))
    }
}

fn process_start_ticks(pid: u32) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    stat.rsplit_once(") ")?.1.split_whitespace().nth(19)?.parse().ok()
}

impl IndexOperationJournal {
    pub fn latest_ack(slug: &str) -> Result<Option<Value>, &'static str> {
        let path = crate::memory::shared_graph_db_path().map_err(|_| "INDEX_PERSISTENCE_FAILED")?;
        let rocks = if std::env::var("CODEGRAPH_QUERY_READER").as_deref() == Ok("true") {
            RocksDBBackend::open_read_only(&path).map_err(|e| e.to_string())
        } else { crate::shared_store::writer(&path) }.map_err(|_| "INDEX_PERSISTENCE_FAILED")?;
        let backend = NamespacedBackend::new(Box::new(rocks), slug);
        match backend.get(b"embedding_generation").map_err(|_| "INDEX_PERSISTENCE_FAILED")? {
            Some(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(|_| "INDEX_JOURNAL_INVALID"),
            None => Ok(None),
        }
    }
    pub fn new(operation_id: &str, attempt: u32, mode: &str) -> Result<Self, &'static str> {
        if !valid_operation_id(operation_id) || !(1..=3).contains(&attempt)
            || !["incremental", "rebuild"].contains(&mode) {
            return Err("INDEX_ARGUMENT_INVALID");
        }
        let owner_pid = std::process::id();
        Ok(Self {
            operation_id: operation_id.to_owned(), attempt, scope: "global".to_owned(),
            mode: mode.to_owned(), status: "running".to_owned(), owner_pid,
            expected_model: String::new(), snapshots: Vec::new(),
            owner_start_ticks: process_start_ticks(owner_pid), events: Vec::new(), ack: None,
        })
    }

    pub fn bind_request(&mut self, model: &str, mut snapshots: Vec<OperationSnapshot>) -> Result<(), &'static str> {
        if !INDEX_MODELS.contains(&model)
            || snapshots.iter().any(|snapshot| !snapshot.valid()) {
            return Err("INDEX_ARGUMENT_INVALID");
        }
        snapshots.sort_by(|left, right| left.repository_id.cmp(&right.repository_id));
        if snapshots.windows(2).any(|pair| pair[0].repository_id == pair[1].repository_id) {
            return Err("INDEX_ARGUMENT_INVALID");
        }
        self.expected_model = model.to_owned();
        self.snapshots = snapshots;
        Ok(())
    }

    pub fn owner_alive(&self) -> bool {
        self.owner_start_ticks.is_some() && self.owner_start_ticks == process_start_ticks(self.owner_pid)
    }

    pub fn event(&mut self, phase: &'static str, event: &'static str, code: &'static str, counts: Value) {
        self.events.push(json!({
            "sequence": self.events.len() + 1,
            "timestampUnix": SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs(),
            "attempt": self.attempt, "phase": phase, "event": event, "code": code, "counts": counts,
        }));
    }

    pub fn persist(&self, slug: &str, metadata: Option<&Value>) -> Result<(), &'static str> {
        let path = crate::memory::shared_graph_db_path().map_err(|_| "INDEX_PERSISTENCE_FAILED")?;
        let rocks = crate::shared_store::writer(&path).map_err(|_| "INDEX_PERSISTENCE_FAILED")?;
        let mut backend = NamespacedBackend::new(Box::new(rocks), slug);
        self.persist_to(&mut backend, metadata)?;
        // Independent read channel for reconciliation while the candidate is
        // being built. The controller never exposes a candidate ACK as served.
        if let Some(path) = std::env::var_os("CODEGRAPH_OPERATION_FILE") {
            use std::io::Write;
            let path = std::path::PathBuf::from(path);
            let temporary = path.with_extension("tmp");
            let mut file = File::create(&temporary).map_err(|_| "INDEX_PERSISTENCE_FAILED")?;
            file.write_all(&serde_json::to_vec(self).map_err(|_| "INDEX_PERSISTENCE_FAILED")?)
                .map_err(|_| "INDEX_PERSISTENCE_FAILED")?;
            file.sync_all().map_err(|_| "INDEX_PERSISTENCE_FAILED")?;
            std::fs::rename(temporary, &path).map_err(|_| "INDEX_PERSISTENCE_FAILED")?;
            if let Some(parent) = path.parent() { File::open(parent).and_then(|file| file.sync_all()).map_err(|_| "INDEX_PERSISTENCE_FAILED")?; }
        }
        Ok(())
    }

    fn persist_to(&self, backend: &mut dyn StorageBackend, metadata: Option<&Value>) -> Result<(), &'static str> {
        let key = format!("index_operation:{}", self.operation_id).into_bytes();
        let mut operations = vec![BatchOperation::Put {
            key, value: serde_json::to_vec(self).map_err(|_| "INDEX_PERSISTENCE_FAILED")?,
        }];
        if let Some(metadata) = metadata {
            operations.push(BatchOperation::Put {
                key: b"embedding_generation".to_vec(),
                value: serde_json::to_vec(metadata).map_err(|_| "INDEX_PERSISTENCE_FAILED")?,
            });
        }
        backend.write_batch(operations).map_err(|_| "INDEX_PERSISTENCE_FAILED")?;
        backend.flush().map_err(|_| "INDEX_PERSISTENCE_FAILED")
    }

    pub fn load(slug: &str, operation_id: &str) -> Result<Option<Self>, &'static str> {
        if !valid_operation_id(operation_id) {
            return Err("INDEX_ARGUMENT_INVALID");
        }
        let path = crate::memory::shared_graph_db_path().map_err(|_| "INDEX_PERSISTENCE_FAILED")?;
        let rocks = crate::shared_store::writer(&path).map_err(|_| "INDEX_PERSISTENCE_FAILED")?;
        let backend = NamespacedBackend::new(Box::new(rocks), slug);
        match backend.get(format!("index_operation:{operation_id}").as_bytes()).map_err(|_| "INDEX_PERSISTENCE_FAILED")? {
            Some(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(|_| "INDEX_JOURNAL_INVALID"),
            None => Ok(None),
        }
    }
}
