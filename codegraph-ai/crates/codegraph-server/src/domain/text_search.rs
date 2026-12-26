// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
// Added by CodeGraph Manager, 2026-10-25:.
// SPDX-License-Identifier: Apache-2.0

//! Read-only literal/regex search over the full text of the served snapshot (`codegraph_search_text`).
//!
//! The corpus is exactly the files of the generation's `sources-manifest.json`, read under the
//! canonical snapshot root and verified against their sha256: never live files, never paths outside
//! the snapshot. Excluded files and interruptions are declared; zero matches is complete only when
//! nothing was excluded for a reason that could hide a match and nothing was cut.

use crate::domain::scope::Filters;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Component, Path};
use std::time::{Duration, Instant};

const MAX_FILE_BYTES: u64 = crate::indexer::MAX_SOURCE_BYTES;
const MAX_LINE_CHARS: usize = 1000;
const MAX_PATTERN_BYTES: usize = 1024;
const MAX_RESULTS: u64 = 1000;
/// once the page is full the rest is only counted, and not beyond this time from the start.
const COUNT_ONLY: Duration = Duration::from_millis(1500);

fn clip(line: &str) -> Value {
    if line.chars().count() <= MAX_LINE_CHARS {
        json!(line)
    } else {
        json!(format!("{}…", line.chars().take(MAX_LINE_CHARS).collect::<String>()))
    }
}

fn bounded(args: &Value, key: &str, default: u64, range: std::ops::RangeInclusive<u64>) -> Result<u64, &'static str> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(value) => value.as_u64().filter(|v| range.contains(v)).ok_or("INDEX_ARGUMENT_INVALID"),
    }
}

/// Search the snapshot rooted at `root` (None: no snapshot served by this engine).
pub(crate) fn search_text(args: &Value, root: Option<&Path>) -> Result<Value, &'static str> {
    let pattern = args
        .get("pattern")
        .and_then(Value::as_str)
        .filter(|p| !p.is_empty() && p.len() <= MAX_PATTERN_BYTES)
        .ok_or("INDEX_ARGUMENT_INVALID")?;
    let mode = args.get("mode").and_then(Value::as_str).unwrap_or("literal");
    if !["literal", "regex"].contains(&mode) {
        return Err("INDEX_ARGUMENT_INVALID");
    }
    let case_sensitive = match args.get("caseSensitive") {
        None | Some(Value::Null) => true,
        Some(value) => value.as_bool().ok_or("INDEX_ARGUMENT_INVALID")?,
    };
    let context = bounded(args, "contextLines", 1, 0..=5)? as usize;
    let max_results = bounded(args, "maxResults", 100, 1..=MAX_RESULTS)? as usize;
    // the files are read in one order and the generation never changes: a page is a start and a length
    let offset = bounded(args, "offset", 0, 0..=u64::from(u32::MAX))? as usize;
    let summary = match args.get("summary") {
        None | Some(Value::Null) => false,
        Some(value) => value.as_bool().ok_or("INDEX_ARGUMENT_INVALID")?,
    };
    let max_files = bounded(args, "maxFiles", u64::MAX, 1..=u64::MAX)?;
    let timeout = bounded(args, "timeoutMs", 5000, 1..=10000)?;
    let filters = Filters::parse(args)?;
    let limits = json!({"maxResults": max_results, "offset": offset, "contextLines": context, "timeoutMs": timeout,
        "maxFiles": (max_files != u64::MAX).then_some(max_files), "maxFileBytes": MAX_FILE_BYTES});
    let scope = json!({
        "kind": "full_text_of_served_snapshot",
        "corpus": "files of the served generation's sources-manifest.json, sha256 verified",
        "lineOriented": true, "mode": mode, "caseSensitive": case_sensitive,
        "admission": "UTF-8 text without NUL bytes, at most 4 MiB per file",
        "notCovered": ["files excluded by the indexer from the snapshot", "files listed under counts.excluded"],
        "scope": filters.describe(),
    });
    let source = if mode == "literal" { regex::escape(pattern) } else { pattern.to_owned() };
    let Ok(matcher) = regex::RegexBuilder::new(&source)
        .case_insensitive(!case_sensitive)
        .size_limit(1 << 22)
        .build()
    else {
        return Ok(json!({"status": "invalid_pattern", "complete": false, "matches": [], "limits": limits, "searchScope": scope}));
    };
    let Some((base, manifest)) = root.and_then(|root| {
        let base = root.canonicalize().ok()?;
        let manifest: BTreeMap<String, String> = std::fs::read(root.parent()?.join("sources-manifest.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())?;
        Some((base, manifest))
    }) else {
        return Ok(json!({"status": "unavailable", "reason": "SOURCE_SNAPSHOT_UNAVAILABLE", "complete": false,
            "matches": [], "limits": limits, "searchScope": scope}));
    };

    let started = Instant::now();
    let deadline = started + Duration::from_millis(timeout);
    let mut matches = Vec::new();
    let mut files: Vec<(usize, &String)> = Vec::new();
    // a result after the page is known: from here on the search only counts
    let mut beyond = false;
    let expired = |beyond: bool| Instant::now() >= if beyond { deadline.min(started + COUNT_ONLY) } else { deadline };
    let mut excluded: BTreeMap<&'static str, usize> = BTreeMap::new();
    let (mut scanned, mut matched_files, mut total, mut filtered) = (0usize, 0usize, 0usize, 0usize);
    let mut truncation: Option<&'static str> = None;
    for (path, digest) in &manifest {
        let relative = Path::new(path);
        if path.is_empty()
            || relative.is_absolute()
            || relative.components().any(|c| !matches!(c, Component::Normal(_)))
        {
            *excluded.entry("path_invalid").or_default() += 1;
            continue;
        }
        if !filters.admits(path, None) {
            filtered += 1;
            continue;
        }
        if scanned as u64 >= max_files {
            truncation = Some("max_files");
            break;
        }
        if expired(beyond) {
            truncation = Some("deadline");
            break;
        }
        let joined = base.join(relative);
        let Ok(metadata) = std::fs::symlink_metadata(&joined) else {
            *excluded.entry("missing").or_default() += 1;
            continue;
        };
        if !metadata.is_file() || joined.canonicalize().ok().is_none_or(|c| !c.starts_with(&base)) {
            *excluded.entry("link_or_outside_root").or_default() += 1;
            continue;
        }
        if metadata.len() > MAX_FILE_BYTES {
            *excluded.entry("too_large").or_default() += 1;
            continue;
        }
        let Ok(bytes) = std::fs::read(&joined) else {
            *excluded.entry("missing").or_default() += 1;
            continue;
        };
        if format!("{:x}", Sha256::digest(&bytes)) != *digest {
            *excluded.entry("source_digest_mismatch").or_default() += 1;
            continue;
        }
        if bytes.contains(&0) {
            *excluded.entry("binary").or_default() += 1;
            continue;
        }
        let Ok(text) = std::str::from_utf8(&bytes) else {
            *excluded.entry("invalid_utf8").or_default() += 1;
            continue;
        };
        scanned += 1;
        let lines: Vec<&str> = text.lines().collect();
        let before = total;
        for (index, line) in lines.iter().enumerate() {
            if index % 1024 == 1023 && expired(beyond) {
                truncation = Some("deadline");
                break;
            }
            for found in matcher.find_iter(line) {
                total += 1;
                if summary || total <= offset {
                    continue;
                }
                if matches.len() >= max_results {
                    beyond = true;
                    continue;
                }
                matches.push(json!({
                    "path": path, "line": index + 1, "column": found.start() + 1,
                    "text": clip(line),
                    "before": lines[index.saturating_sub(context)..index].iter().map(|l| clip(l)).collect::<Vec<_>>(),
                    "after": lines[(index + 1).min(lines.len())..(index + 1 + context).min(lines.len())].iter().map(|l| clip(l)).collect::<Vec<_>>(),
                }));
            }
        }
        if total > before {
            matched_files += 1;
            if summary {
                files.push((total - before, path));
            }
        }
        if truncation.is_some() {
            break;
        }
    }
    let excluded_total: usize = excluded.values().sum();
    // every admitted file was read to its end: the totals are exact and the order of a summary is final
    let read_all = truncation.is_none();
    if summary {
        files.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(b.1)));
        beyond = files.len() > offset.saturating_add(max_results);
        files = files.into_iter().skip(offset).take(max_results).collect();
    }
    let returned = if summary { files.len() } else { matches.len() };
    if beyond && !(summary && !read_all) {
        truncation = Some("max_results");
    }
    let has_more = beyond || truncation == Some("deadline");
    let mut value = json!({
        "status": "ok",
        "complete": truncation.is_none() && excluded_total == 0 && offset == 0,
        "result": if returned > 0 { "matches" } else if total > 0 { "page_empty" } else if read_all && excluded_total == 0 { "no_match_complete" } else { "no_match_partial" },
        "countQuality": if read_all { "exact" } else { "lower_bound" },
        "counts": {"filesInSnapshot": manifest.len(), "filesFilteredOut": filtered, "filesScanned": scanned,
            "filesMatched": matched_files, "matches": total, "returned": returned, "excluded": excluded},
        "hasMore": has_more,
        "limits": limits,
        "searchScope": scope,
    });
    if summary {
        value["files"] = files.iter().map(|(count, path)| json!({"path": path, "matches": count})).collect();
    } else {
        value["matches"] = matches.into();
    }
    // a page that brought nothing would be asked for again for ever; an interrupted summary has no final order
    if has_more && returned > 0 && (read_all || !summary) {
        value["nextOffset"] = json!(offset + returned);
    }
    if let Some(reason) = truncation {
        let recoverable = match reason {
            "max_results" if (max_results as u64) < MAX_RESULTS => json!("maxResults"),
            "max_results" => json!("offset"),
            "max_files" => json!("maxFiles"),
            "deadline" if timeout < 10000 => json!("timeoutMs"),
            _ => json!(false),
        };
        value["truncation"] = json!({"reason": reason, "recoverable": recoverable});
    }
    Ok(value)
}
