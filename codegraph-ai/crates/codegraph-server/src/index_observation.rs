// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! bounded telemetry independent of MCP and RocksDB.
use serde_json::{json, Value};
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

type Handle = Arc<Mutex<Value>>;
static ACTIVE: OnceLock<Mutex<Option<Handle>>> = OnceLock::new();
tokio::task_local! { static OPERATION: Handle; }

pub fn timestamp() -> String {
    let seconds = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    let z = seconds as i64 / 86400 + 719468;
    let era = z / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    year += i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z", seconds / 3600 % 24, seconds / 60 % 60, seconds % 60)
}

pub fn begin(operation: &str, attempt: u32, model: &str, snapshots: Value) -> Handle {
    let handle = Arc::new(Mutex::new(json!({"operationId": operation, "attempt": attempt,
        "scope":"global", "expectedModel": model, "snapshots": snapshots, "generation":null,
        "phase":"waiting", "phaseState":"running", "unit":null,
        "processed":null,"total":null,"succeeded":null,"skipped":null,"failed":null,
        "totalRevision":0,"phaseStartedAt":timestamp(),"lastAdvancedAt":null})));
    if let Ok(mut active) = ACTIVE.get_or_init(|| Mutex::new(None)).lock() {
        *active = Some(handle.clone());
    }
    handle
}

pub async fn scoped<T>(handle: Handle, future: impl std::future::Future<Output = T>) -> T {
    OPERATION.scope(handle, future).await
}

fn update(f: impl FnOnce(&mut Value)) {
    let _ = OPERATION.try_with(|handle| {
        if let Ok(mut value) = handle.lock() { f(&mut value); }
    });
}

pub fn phase(name: &str, unit: Option<&str>) {
    update(|value| {
        value["phase"] = json!(name);
        value["phaseState"] = json!("running");
        value["unit"] = json!(unit);
        value["phaseStartedAt"] = json!(timestamp());
        value["lastAdvancedAt"] = json!(timestamp());
        value["processed"] = if unit.is_some() { json!(0) } else { Value::Null };
        for key in ["total", "succeeded", "skipped", "failed"] { value[key] = Value::Null; }
        value["totalRevision"] = json!(0);
    });
}

pub fn total(count: usize) {
    update(|value| {
        if value["total"].as_u64() != Some(count as u64) {
            value["totalRevision"] = json!(value["totalRevision"].as_u64().unwrap_or(0) + 1);
        }
        value["total"] = json!(count);
    });
}

pub fn advance(succeeded: usize, skipped: usize, failed: usize) {
    update(|value| {
        for (key, count) in [("succeeded", succeeded), ("skipped", skipped), ("failed", failed)] {
            value[key] = json!(value[key].as_u64().unwrap_or(0) + count as u64);
        }
        value["processed"] = json!(value["processed"].as_u64().unwrap_or(0) + (succeeded + skipped + failed) as u64);
        if succeeded + skipped + failed > 0 { value["lastAdvancedAt"] = json!(timestamp()); }
    });
}

pub fn complete(not_required: bool) {
    update(|value| value["phaseState"] = json!(if not_required { "not_required" } else { "completed" }));
}

pub fn generation(number: u64) { update(|value| value["generation"] = json!(number)); }

fn number(path: &Path) -> Option<f64> { fs::read_to_string(path).ok()?.trim().parse().ok() }
fn positive(value: f64) -> Option<f64> { (value.is_finite() && value > 0.0).then_some(value) }
fn cpus(value: &str) -> Option<f64> {
    let mut count = 0u64;
    for part in value.trim().split(',') {
        let ends: Vec<_> = part.split('-').collect();
        let first = ends.first()?.parse::<u64>().ok()?;
        let last = if ends.len() == 2 { ends[1].parse::<u64>().ok()? } else if ends.len() == 1 { first } else { return None };
        count = count.checked_add(last.checked_sub(first)?.checked_add(1)?)?;
    }
    positive(count as f64)
}

fn unescape(value: &str) -> String {
    value.replace("\\040", " ").replace("\\011", "\t").replace("\\012", "\n").replace("\\134", "\\")
}

fn locate(cgroups: &str, mounts: &str, controller: &str, v2: bool) -> Option<(PathBuf, PathBuf)> {
    let group = cgroups.lines().find_map(|line| {
        let fields: Vec<_> = line.splitn(3, ':').collect();
        if fields.len() != 3 { return None; }
        let matched = if v2 { fields[1].is_empty() } else { fields[1].split(',').any(|part| part == controller) };
        matched.then_some(fields[2])
    })?;
    for line in mounts.lines() {
        let (before, after) = line.split_once(" - ")?;
        let fields: Vec<_> = before.split_whitespace().collect();
        let options: Vec<_> = after.split_whitespace().collect();
        if fields.len() < 5 || options.len() < 3 { continue; }
        if options[0] != if v2 { "cgroup2" } else { "cgroup" } { continue; }
        if !v2 && !options[2].split(',').any(|part| part == controller) { continue; }
        let root = unescape(fields[3]);
        let mount = PathBuf::from(unescape(fields[4]));
        let relative = Path::new(group).strip_prefix(Path::new(&root)).ok()?;
        if relative.components().any(|part| !matches!(part, std::path::Component::Normal(_))) { continue; }
        return Some((mount.join(relative), mount));
    }
    None
}

fn limits(leaf: &Path, root: &Path, v2: bool, cpu: bool) -> (Option<f64>, &'static str) {
    let mut finite = Vec::new();
    let mut observed = false;
    for directory in leaf.ancestors().take_while(|dir| dir.starts_with(root)) {
        if cpu {
            if v2 {
                if let Ok(raw) = fs::read_to_string(directory.join("cpu.max")) {
                    let fields: Vec<_> = raw.split_whitespace().collect();
                    if fields.len() == 2 {
                        if fields[0] == "max" { observed = true; }
                        else if let (Ok(quota), Ok(period)) = (fields[0].parse::<f64>(), fields[1].parse::<f64>()) {
                            if let Some(value) = positive(quota / period) { finite.push(value); observed = true; }
                        }
                    }
                }
            } else if let (Some(quota), Some(period)) = (number(&directory.join("cpu.cfs_quota_us")), number(&directory.join("cpu.cfs_period_us"))) {
                if quota == -1.0 { observed = true; }
                else if let Some(value) = positive(quota / period) { finite.push(value); observed = true; }
            }
            let cpuset = directory.join(if v2 { "cpuset.cpus.effective" } else { "cpuset.cpus" });
            if let Some(value) = fs::read_to_string(cpuset).ok().and_then(|s| cpus(&s)) { finite.push(value); }
        } else {
            let file = directory.join(if v2 { "memory.max" } else { "memory.limit_in_bytes" });
            if let Ok(raw) = fs::read_to_string(file) {
                if raw.trim() == "max" { observed = true; }
                else if let Ok(number) = raw.trim().parse::<f64>() {
                    if !v2 && number >= (1u64 << 60) as f64 { observed = true; }
                    else if let Some(value) = positive(number) { finite.push(value); observed = true; }
                }
            }
        }
    }
    let limit = finite.into_iter().reduce(f64::min);
    (limit, if limit.is_some() { "finite" } else if observed { "unlimited" } else { "unavailable" })
}

pub struct ResourceSampler { previous: Option<(Instant, f64)>, }
impl Default for ResourceSampler { fn default() -> Self { Self { previous: None } } }
impl ResourceSampler {
    pub fn sample(&mut self, cgroups: &str, mounts: &str, now: Instant) -> Value {
        let v2 = cgroups.lines().any(|line| line.starts_with("0::"));
        let cpu = locate(cgroups, mounts, "cpu", v2);
        let memory = locate(cgroups, mounts, "memory", v2);
        let usage = cpu.as_ref().and_then(|(leaf, _)| {
            if v2 { fs::read_to_string(leaf.join("cpu.stat")).ok()?.lines().find_map(|line| {
                let fields: Vec<_> = line.split_whitespace().collect();
                if fields.len() == 2 && fields[0] == "usage_usec" { fields[1].parse::<f64>().ok().map(|v| v / 1e6) } else { None }
            }) } else {
                let (leaf, _) = locate(cgroups, mounts, "cpuacct", false)?;
                number(&leaf.join("cpuacct.usage")).map(|v| v / 1e9)
            }
        }).filter(|value| value.is_finite() && *value >= 0.0);
        let interval = self.previous.and_then(|(last, old)| {
            let duration = now.checked_duration_since(last)?.as_secs_f64();
            let delta = usage? - old;
            (duration > 0.0 && delta >= 0.0).then_some((duration, delta / duration))
        });
        self.previous = usage.map(|value| (now, value));
        let (mut cpu_limit, mut cpu_state) = cpu.as_ref().map(|(leaf, root)| limits(leaf, root, v2, true)).unwrap_or((None,"unavailable"));
        // v1 cpuset commonly has its own controller mount, independent of cpu.
        if !v2 {
            if let Some((leaf, root)) = locate(cgroups, mounts, "cpuset", false) {
                for directory in leaf.ancestors().take_while(|dir| dir.starts_with(&root)) {
                    if let Some(count) = fs::read_to_string(directory.join("cpuset.cpus")).ok().and_then(|s| cpus(&s)) {
                        cpu_limit = Some(cpu_limit.map_or(count, |quota| quota.min(count)));
                        cpu_state = "finite";
                    }
                }
            }
        }
        let (mem_limit, mem_state) = memory.as_ref().map(|(leaf, root)| limits(leaf, root, v2, false)).unwrap_or((None,"unavailable"));
        let memory_bytes = memory.as_ref().and_then(|(leaf,_)| fs::read_to_string(leaf.join(if v2 {"memory.current"} else {"memory.usage_in_bytes"})).ok()?.trim().parse::<u64>().ok());
        let cores = interval.map(|(_,cores)| cores);
        json!({"source":if v2 {"cgroup_v2"} else {"cgroup_v1"}, "scope":"engine_container",
            "windowSeconds":interval.map(|(seconds,_)| seconds),"cpuCores":cores,"cpuLimitCores":cpu_limit,
            "cpuPercent":cores.zip(cpu_limit).map(|(usage,limit)|100.0*usage/limit),
            "cpuLimitState":cpu_state,"cpuLimitVisibility":if cpu.is_some(){"partial"}else{"unavailable"},
            "memoryBytes":memory_bytes,"memoryLimitBytes":mem_limit.map(|v|v as u64),
            "memoryPercent":memory_bytes.zip(mem_limit).map(|(usage,limit)|100.0*usage as f64/limit),
            "memoryLimitState":mem_state,"memoryLimitVisibility":if memory.is_some(){"partial"}else{"unavailable"},
            "memoryIncludesCache":true})
    }
}

fn publish(directory: &Path, instance: &str, sequence: u64, snapshot: &Value) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    if fs::symlink_metadata(directory)?.file_type().is_symlink() { return Err(std::io::ErrorKind::InvalidInput.into()); }
    let content = serde_json::to_vec(snapshot)?;
    if content.len() > 131072 { return Err(std::io::ErrorKind::InvalidData.into()); }
    let temporary = directory.join(format!(".{instance}-{sequence}.tmp"));
    let mut file = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&temporary)?;
    let result = file.write_all(&content).and_then(|_| fs::rename(&temporary, directory.join("engine-observation.json")));
    if result.is_err() { let _ = fs::remove_file(&temporary); }
    result
}

pub fn start() -> Result<(), &'static str> {
    let Ok(directory) = std::env::var("CODEGRAPH_TELEMETRY_DIR") else { return Ok(()); };
    let period = std::env::var("INDEX_OBSERVATION_POLL_SECONDS").unwrap_or_else(|_|"5".into()).parse::<u64>()
        .ok().filter(|v|(1..=30).contains(v)).ok_or("INDEX_OBSERVATION_CONFIG_INVALID")?;
    let mut bytes = [0u8;16];
    fs::File::open("/dev/urandom").and_then(|mut file| file.read_exact(&mut bytes)).map_err(|_|"INDEX_OBSERVATION_UNAVAILABLE")?;
    bytes[6] = (bytes[6]&15)|64; bytes[8] = (bytes[8]&63)|128;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    let instance = format!("{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..]);
    std::thread::Builder::new().name("index-observation".into()).spawn(move || {
        let mut sampler = ResourceSampler::default();
        let mut sequence = 0u64;
        loop {
            let progress = ACTIVE.get().and_then(|active| active.lock().ok()?.clone())
                .and_then(|handle| handle.lock().ok().map(|value| value.clone()));
            let resources = sampler.sample(&fs::read_to_string("/proc/self/cgroup").unwrap_or_default(),
                &fs::read_to_string("/proc/self/mountinfo").unwrap_or_default(), Instant::now());
            let snapshot = json!({"schemaVersion":1,"engineInstanceId":instance,"sequence":sequence,
                "repositoryId":std::env::var("CODEGRAPH_REPOSITORY_ID").ok(),"role":std::env::var("CODEGRAPH_QUERY_ROLE").ok(),
                "sampledAt":timestamp(),"progress":progress,"resources":resources});
            if publish(Path::new(&directory), &instance, sequence, &snapshot).is_err() {
                tracing::warn!("INDEX_OBSERVATION_UNAVAILABLE");
            }
            sequence += 1;
            std::thread::sleep(Duration::from_secs(period));
        }
    }).map_err(|_|"INDEX_OBSERVATION_UNAVAILABLE")?;
    Ok(())
}
