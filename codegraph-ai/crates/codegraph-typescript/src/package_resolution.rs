// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! (part 1): package specifiers of the repository.
//! facts read once below the common root of the indexed files
//! self-reference (with `exports`) and `workspace:` dependencies of a unique package name
//! `exports` subpaths, patterns and conditions in file order (a key that may be active in some environment stops);
//! `main`/`module`/`types`; published file → the one source file.
//! `imports` (`#name`), read like `exports`; the packages of a workspace;
//! `paths` and `baseUrl` of the nearest `tsconfig.json`/`jsconfig.json`.
//! Any doubt gives no module: the import stays opaque, as before.
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;

/// the workspace roots of the process (`--workspace`, LSP folders).
static WORKSPACE_ROOTS: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// the indexed workspace roots bound the `package.json`/`tsconfig.json` facts.
pub fn set_workspace_roots(roots: &[PathBuf]) {
    if let Ok(mut current) = WORKSPACE_ROOTS.lock() {
        for root in roots {
            if !current.contains(root) {
                current.push(root.clone());
            }
        }
    }
}

/// The boundary of the facts: the innermost workspace root holding every indexed file, else the nearest directory
/// holding them with a `.git` entry (a checkout), else their common directory.
fn boundary(common: &Path) -> PathBuf {
    let registered = WORKSPACE_ROOTS.lock().map(|r| r.clone()).unwrap_or_default();
    if let Some(root) = registered.iter().filter(|r| common.starts_with(r)).max_by_key(|r| r.components().count()) {
        return root.clone();
    }
    common.ancestors().find(|dir| dir.join(".git").exists()).unwrap_or(common).to_path_buf()
}

/// JSON with the order of the object keys kept (the order of `exports` conditions decides).
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Json {
    Null,
    Bool(bool),
    Num(String),
    Str(String),
    Arr(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

impl Json {
    pub(crate) fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Obj(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
    pub(crate) fn as_str(&self) -> Option<&str> {
        match self {
            Json::Str(s) => Some(s),
            _ => None,
        }
    }
}

struct Parser<'a> {
    s: &'a [u8],
    i: usize,
    /// JSONC (`tsconfig.json`): comments and trailing commas; strict JSON (`package.json`) otherwise
    lenient: bool,
}

impl Parser<'_> {
    fn space(&mut self) -> Option<()> {
        loop {
            while self.i < self.s.len() && matches!(self.s[self.i], b' ' | b'\t' | b'\n' | b'\r') {
                self.i += 1;
            }
            if self.lenient && self.s[self.i..].starts_with(b"//") {
                while self.i < self.s.len() && self.s[self.i] != b'\n' {
                    self.i += 1;
                }
            } else if self.lenient && self.s[self.i..].starts_with(b"/*") {
                let end = self.s[self.i + 2..].windows(2).position(|w| w == b"*/")?;
                self.i += end + 4;
            } else {
                return Some(());
            }
        }
    }
    fn peek(&self) -> Option<u8> {
        self.s.get(self.i).copied()
    }
    fn eat(&mut self, c: u8) -> bool {
        if self.peek() == Some(c) {
            self.i += 1;
            true
        } else {
            false
        }
    }
    fn value(&mut self, depth: usize) -> Option<Json> {
        if depth > 64 {
            return None;
        }
        self.space()?;
        match self.peek()? {
            b'{' => {
                self.i += 1;
                let mut entries: Vec<(String, Json)> = Vec::new();
                loop {
                    self.space()?;
                    if self.eat(b'}') {
                        // an empty object, or a trailing comma (JSONC only)
                        if !entries.is_empty() && !self.lenient {
                            return None; // `{"a": 1,}`
                        }
                        return Some(Json::Obj(entries));
                    }
                    let key = self.string()?;
                    self.space()?;
                    if !self.eat(b':') {
                        return None;
                    }
                    let value = self.value(depth + 1)?;
                    // `JSON.parse`: the last value, at the position of the first key
                    match entries.iter_mut().find(|(k, _)| *k == key) {
                        Some(entry) => entry.1 = value,
                        None => entries.push((key, value)),
                    }
                    self.space()?;
                    if self.eat(b',') {
                        continue;
                    }
                    self.space()?;
                    if self.eat(b'}') {
                        return Some(Json::Obj(entries));
                    }
                    return None;
                }
            }
            b'[' => {
                self.i += 1;
                let mut items = Vec::new();
                loop {
                    self.space()?;
                    if self.eat(b']') {
                        if !items.is_empty() && !self.lenient {
                            return None; // `[1,]`
                        }
                        return Some(Json::Arr(items));
                    }
                    items.push(self.value(depth + 1)?);
                    self.space()?;
                    if self.eat(b',') {
                        continue;
                    }
                    self.space()?;
                    if self.eat(b']') {
                        return Some(Json::Arr(items));
                    }
                    return None;
                }
            }
            b'"' => self.string().map(Json::Str),
            b't' if self.s[self.i..].starts_with(b"true") => {
                self.i += 4;
                Some(Json::Bool(true))
            }
            b'f' if self.s[self.i..].starts_with(b"false") => {
                self.i += 5;
                Some(Json::Bool(false))
            }
            b'n' if self.s[self.i..].starts_with(b"null") => {
                self.i += 4;
                Some(Json::Null)
            }
            b'-' | b'0'..=b'9' => {
                let start = self.i;
                while self.i < self.s.len() && matches!(self.s[self.i], b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9') {
                    self.i += 1;
                }
                let text = std::str::from_utf8(&self.s[start..self.i]).ok()?;
                text.parse::<f64>().ok()?;
                Some(Json::Num(text.to_owned()))
            }
            _ => None,
        }
    }
    fn string(&mut self) -> Option<String> {
        if !self.eat(b'"') {
            return None;
        }
        let mut out: Vec<u16> = Vec::new();
        let mut raw: Vec<u8> = Vec::new();
        let flush = |raw: &mut Vec<u8>, out: &mut Vec<u16>| -> Option<()> {
            out.extend(std::str::from_utf8(raw).ok()?.encode_utf16());
            raw.clear();
            Some(())
        };
        loop {
            let c = self.peek()?;
            self.i += 1;
            match c {
                b'"' => {
                    flush(&mut raw, &mut out)?;
                    return String::from_utf16(&out).ok();
                }
                b'\\' => {
                    flush(&mut raw, &mut out)?;
                    let e = self.peek()?;
                    self.i += 1;
                    let unit = match e {
                        b'"' => b'"' as u16,
                        b'\\' => b'\\' as u16,
                        b'/' => b'/' as u16,
                        b'b' => 8,
                        b'f' => 12,
                        b'n' => 10,
                        b'r' => 13,
                        b't' => 9,
                        b'u' => {
                            let hex = std::str::from_utf8(self.s.get(self.i..self.i + 4)?).ok()?;
                            self.i += 4;
                            u16::from_str_radix(hex, 16).ok()?
                        }
                        _ => return None,
                    };
                    out.push(unit);
                }
                0..=0x1f => return None,
                _ => raw.push(c),
            }
        }
    }
}

/// Strict JSON (`lenient = false`, as `JSON.parse`) or JSONC (`lenient = true`, as `tsc`); a leading BOM is skipped.
pub(crate) fn parse_json(text: &str, lenient: bool) -> Option<Json> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut p = Parser { s: text.as_bytes(), i: 0, lenient };
    let value = p.value(0)?;
    p.space()?;
    (p.i == p.s.len()).then_some(value)
}

/// The facts of one `tsconfig.json` chain.
#[derive(Clone, Debug, Default)]
struct TsConfig {
    custom_conditions: Vec<String>,
    module_resolution: Option<String>,
    root_dir: Option<PathBuf>,
    out_dir: Option<PathBuf>,
    base_url: Option<PathBuf>,
    /// The directory the targets start from, and the keys of `paths` in file order.
    paths: Option<(PathBuf, Vec<(String, Vec<String>)>)>,
    /// JavaScript files belong to the program: `jsconfig.json`, `allowJs`, `checkJs`.
    javascript: bool,
}

/// The configuration a directory gives its files: with `references` and no `paths` of its own, those the referenced ones agree on.
fn directory_config(path: &Path) -> TsConfig {
    let mut config = load_tsconfig(path, 0, &mut HashSet::new()).unwrap_or_default();
    config.javascript |= path.file_name().is_some_and(|n| n == "jsconfig.json");
    if config.paths.is_none() && config.base_url.is_none() {
        let json = std::fs::read_to_string(path).ok().and_then(|text| parse_json(&text, true));
        let dir = path.parent().unwrap_or(path);
        let referenced: Vec<TsConfig> = match json.as_ref().and_then(|j| j.get("references")) {
            Some(Json::Arr(items)) => items.iter().filter_map(|i| i.get("path").and_then(Json::as_str)).filter_map(|p| {
                let file = normalize(&dir.join(p))?;
                let file = if file.is_dir() { file.join("tsconfig.json") } else { file };
                // a project further down has its own directory
                (file.parent() == Some(dir)).then(|| load_tsconfig(&file, 0, &mut HashSet::new())).flatten()
            }).filter(|c| c.paths.is_some() || c.base_url.is_some()).collect(),
            _ => Vec::new(),
        };
        if let Some(first) = referenced.first().filter(|first| referenced.iter().all(|c| c.paths == first.paths && c.base_url == first.base_url)) {
            config.paths = first.paths.clone();
            config.base_url = first.base_url.clone();
            config.javascript |= first.javascript;
        }
    }
    config
}

fn load_tsconfig(path: &Path, depth: usize, seen: &mut HashSet<PathBuf>) -> Option<TsConfig> {
    if depth > 8 || !seen.insert(path.to_path_buf()) {
        return None;
    }
    let json = parse_json(&std::fs::read_to_string(path).ok()?, true)?;
    let dir = path.parent()?;
    let mut config = TsConfig::default();
    let bases: Vec<&str> = match json.get("extends") {
        Some(Json::Str(s)) => vec![s.as_str()],
        Some(Json::Arr(items)) => items.iter().filter_map(Json::as_str).collect(),
        _ => Vec::new(),
    };
    for base in bases {
        // only a relative file of the repository; a package base brings no facts
        if !(base.starts_with("./") || base.starts_with("../")) {
            continue;
        }
        let mut file = dir.join(base);
        if file.extension().map_or(true, |e| e != "json") {
            file = PathBuf::from(format!("{}.json", file.display()));
        }
        if let Some(parent) = load_tsconfig(&normalize(&file)?, depth + 1, seen) {
            let TsConfig { custom_conditions, module_resolution, root_dir, out_dir, base_url, paths, javascript } = parent;
            config.base_url = base_url.or(config.base_url);
            config.paths = paths.or(config.paths);
            config.javascript |= javascript;
            if !custom_conditions.is_empty() {
                config.custom_conditions = custom_conditions;
            }
            config.module_resolution = module_resolution.or(config.module_resolution);
            config.root_dir = root_dir.or(config.root_dir);
            config.out_dir = out_dir.or(config.out_dir);
        }
    }
    if let Some(options) = json.get("compilerOptions") {
        if let Some(Json::Arr(items)) = options.get("customConditions") {
            config.custom_conditions = items.iter().filter_map(Json::as_str).map(str::to_owned).collect();
        }
        if let Some(value) = options.get("moduleResolution").and_then(Json::as_str) {
            config.module_resolution = Some(value.to_ascii_lowercase());
        }
        if let Some(value) = options.get("rootDir").and_then(Json::as_str) {
            config.root_dir = normalize(&dir.join(value));
        }
        if let Some(value) = options.get("outDir").and_then(Json::as_str) {
            config.out_dir = normalize(&dir.join(value));
        }
        if let Some(value) = options.get("baseUrl").and_then(Json::as_str) {
            config.base_url = normalize(&dir.join(value));
        }
        if let Some(Json::Obj(entries)) = options.get("paths") {
            let keys = entries.iter().map(|(key, targets)| {
                let targets = if let Json::Arr(items) = targets { items.iter().filter_map(Json::as_str).map(str::to_owned).collect() } else { Vec::new() };
                (key.clone(), targets)
            }).collect();
            config.paths = Some((config.base_url.clone().unwrap_or_else(|| dir.to_path_buf()), keys));
        }
        for key in ["allowJs", "checkJs"] {
            if let Some(Json::Bool(value)) = options.get(key) {
                config.javascript |= *value;
            }
        }
    }
    seen.remove(path);
    Some(config)
}

/// `.` and `..` folded; None when `..` climbs above the root.
fn normalize(path: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !matches!(out.components().next_back(), Some(Component::Normal(_))) {
                    return None;
                }
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    Some(out)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Kind {
    /// an ESM import (value)
    Import,
    /// `require()`
    Require,
    /// a type
    Type,
}

/// Where the conditions of a key lead.
#[derive(Clone, Debug, PartialEq)]
enum Target {
    /// To this module of the repository.
    Found(String),
    /// To a file or a package that is not in the repository.
    Missing,
    NoMatch,
    /// Not told.
    Stop,
}

/// conditions the environment sets. Any other one (`source`, `development`) is the project's own.
const ENVIRONMENTS: &[&str] = &["node", "node-addons", "module-sync", "browser", "deno", "bun", "worker", "workerd", "worklet", "edge-light", "edge-routine",
    "react-native", "electron", "react-server", "netlify", "convex", "import", "require", "types", "style", "script"];

const PLATFORM: &[&str] = &["assert", "buffer", "child_process", "cluster", "crypto", "dgram", "dns", "events", "fs", "http", "http2", "https",
    "module", "net", "os", "path", "perf_hooks", "process", "querystring", "readline", "stream", "string_decoder", "timers", "tls", "tty",
    "url", "util", "v8", "vm", "worker_threads", "zlib"];

const SOURCE_EXTENSIONS: [&str; 6] = [".ts", ".tsx", ".mts", ".cts", ".js", ".jsx"];
const OUTPUT_EXTENSIONS: [&str; 6] = [".d.ts", ".d.mts", ".d.cts", ".js", ".mjs", ".cjs"];

#[derive(Default)]
pub(crate) struct Packages {
    root: Option<PathBuf>,
    /// directory -> its `package.json` (None: present but not strict JSON)
    manifests: HashMap<PathBuf, Option<Json>>,
    /// directory -> its `tsconfig.json` chain
    configs: HashMap<PathBuf, TsConfig>,
    /// package name -> directories
    by_name: HashMap<String, Vec<PathBuf>>,
    /// package directory -> (outDir, rootDir) of its `tsconfig*.json`, plus (dist, src)
    out_maps: HashMap<PathBuf, Vec<(PathBuf, PathBuf)>>,
    /// package directory -> the root of the workspace it is a member of
    members: HashMap<PathBuf, PathBuf>,
}

/// The patterns of the member packages: `workspaces` of `package.json`, `packages` of `pnpm-workspace.yaml`.
fn workspace_patterns(dir: &Path, manifest: &Json) -> Vec<String> {
    let listed = match manifest.get("workspaces") {
        Some(Json::Arr(items)) => Some(items),
        Some(o @ Json::Obj(_)) => match o.get("packages") {
            Some(Json::Arr(items)) => Some(items),
            _ => None,
        },
        _ => None,
    };
    if let Some(items) = listed {
        return items.iter().filter_map(Json::as_str).map(str::to_owned).collect();
    }
    let Ok(text) = std::fs::read_to_string(dir.join("pnpm-workspace.yaml")) else { return Vec::new() };
    text.lines().skip_while(|l| l.trim_end() != "packages:").skip(1).take_while(|l| l.trim().is_empty() || l.starts_with([' ', '-', '#']))
        .filter_map(|l| l.trim().strip_prefix('-')).map(|l| l.split(" #").next().unwrap_or("").trim().trim_matches(['"', '\'']).to_owned()).collect()
}

/// `packages/*`, `apps/**`, `packages/core` against a path below the root.
fn pattern_matches(pattern: &[&str], path: &[&str]) -> bool {
    match (pattern.first(), path.first()) {
        (None, None) => true,
        (Some(&"**"), _) => pattern_matches(&pattern[1..], path) || !path.is_empty() && pattern_matches(pattern, &path[1..]),
        (Some(p), Some(s)) => {
            let fits = match p.split_once('*') {
                None => p == s,
                Some((head, tail)) => s.len() >= head.len() + tail.len() && s.starts_with(head) && s.ends_with(tail),
            };
            fits && pattern_matches(&pattern[1..], &path[1..])
        }
        _ => false,
    }
}

/// Whether the version range of a dependency admits the version of the package.
fn admits(range: &str, version: &str) -> bool {
    fn numbers(text: &str) -> Option<Vec<u64>> {
        let core = text.split(['-', '+']).next().unwrap_or("");
        core.split('.').filter(|p| !matches!(*p, "x" | "X" | "*")).map(|p| p.parse().ok()).collect()
    }
    let Some(have) = numbers(version).filter(|v| v.len() == 3) else { return false };
    range.split("||").any(|all| {
        let all = all.trim().replace(">= ", ">=").replace("<= ", "<=").replace("> ", ">").replace("< ", "<");
        if all.is_empty() || all == "*" || all == "latest" {
            return true;
        }
        all.split_whitespace().all(|one| {
            let start = one.find(|c: char| c.is_ascii_digit()).unwrap_or(one.len());
            let (op, text) = one.split_at(start);
            let Some(want) = numbers(text).filter(|w| !w.is_empty()) else { return matches!(one, "x" | "X" | "*") };
            let mut full = want.clone();
            full.resize(3, 0);
            let below = |keep: usize| have[..keep.min(want.len())] == full[..keep.min(want.len())];
            match op.trim_end_matches('v') {
                "^" => {
                    let keep = full.iter().position(|n| *n != 0).map_or(want.len(), |i| i + 1);
                    have >= full && below(keep)
                }
                "~" => have >= full && below(2),
                ">=" => have >= full,
                ">" => have > full,
                "<=" => have <= full,
                "<" => have < full,
                "" | "=" => below(want.len()),
                _ => false,
            }
        })
    })
}

fn is_typescript(path: &str) -> bool {
    [".ts", ".tsx", ".mts", ".cts"].iter().any(|e| path.ends_with(e))
}

/// A specifier that is no path: a package, `#name`, an alias of `paths`.
pub(crate) fn is_named(specifier: &str) -> bool {
    is_package_specifier(specifier) || specifier.len() > 1 && specifier.starts_with('#') && !specifier.starts_with("#/")
}

/// a package specifier (not relative, absolute, `#import` or with a scheme).
pub(crate) fn is_package_specifier(specifier: &str) -> bool {
    !specifier.is_empty() && !specifier.starts_with('.') && !specifier.starts_with('/') && !specifier.starts_with('#') && !specifier.contains(':')
}

impl Packages {
    /// `files` are all indexed files (the root), `modules` the TS/JS modules.
    pub(crate) fn read<'a>(files: impl Iterator<Item = &'a str>, modules: impl Iterator<Item = &'a str>) -> Self {
        let mut root: Option<PathBuf> = None;
        for file in files {
            let path = Path::new(file);
            if !path.is_absolute() {
                return Self::default();
            }
            let dir = path.parent().unwrap_or(path).to_path_buf();
            root = Some(match root {
                None => dir,
                Some(r) => {
                    let common: PathBuf = r.components().zip(dir.components()).take_while(|(a, b)| a == b).map(|(a, _)| a.as_os_str()).collect();
                    common
                }
            });
        }
        let Some(root) = root.map(|common| boundary(&common)) else { return Self::default() };
        let mut dirs: BTreeSet<PathBuf> = BTreeSet::new();
        for module in modules {
            let path = Path::new(module);
            if !path.starts_with(&root) || path.components().any(|c| c.as_os_str() == "node_modules") {
                continue;
            }
            let mut current = path.parent();
            while let Some(dir) = current {
                if !dir.starts_with(&root) || !dirs.insert(dir.to_path_buf()) {
                    break;
                }
                current = dir.parent();
            }
        }
        let mut packages = Self { root: Some(root), ..Self::default() };
        for dir in &dirs {
            let manifest = dir.join("package.json");
            if manifest.is_file() {
                let json = std::fs::read_to_string(&manifest).ok().and_then(|text| parse_json(&text, false)).filter(|j| matches!(j, Json::Obj(_)));
                if let Some(name) = json.as_ref().and_then(|j| j.get("name")).and_then(Json::as_str) {
                    packages.by_name.entry(name.to_owned()).or_default().push(dir.clone());
                }
                if json.is_some() {
                    let mut pairs = vec![(dir.join("dist"), dir.join("src"))];
                    if let Ok(entries) = std::fs::read_dir(dir) {
                        let mut names: Vec<String> = entries.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
                        names.sort();
                        for name in names.into_iter().filter(|n| n.starts_with("tsconfig") && n.ends_with(".json")) {
                            if let Some(TsConfig { out_dir: Some(out), root_dir: Some(src), .. }) = load_tsconfig(&dir.join(name), 0, &mut HashSet::new()) {
                                if !pairs.contains(&(out.clone(), src.clone())) {
                                    pairs.push((out, src));
                                }
                            }
                        }
                    }
                    packages.out_maps.insert(dir.clone(), pairs);
                }
                packages.manifests.insert(dir.clone(), json);
            }
            if let Some(config) = ["tsconfig.json", "jsconfig.json"].iter().map(|f| dir.join(f)).find(|f| f.is_file()) {
                packages.configs.insert(dir.clone(), directory_config(&config));
            }
        }
        packages.read_workspaces();
        packages
    }

    /// The nearest directory above `from` (inside the root) with an entry in `map`.
    fn nearest<'m, T>(&self, from: &Path, map: &'m HashMap<PathBuf, T>) -> Option<(&'m Path, &'m T)> {
        let root = self.root.as_ref()?;
        let mut current = from.parent();
        while let Some(dir) = current {
            if !dir.starts_with(root) {
                return None;
            }
            if let Some((key, value)) = map.get_key_value(dir) {
                return Some((key.as_path(), value));
            }
            current = dir.parent();
        }
        None
    }

    /// a specifier that certainly names nothing of the repository: a module of the platform, or a
    /// dependency a `package.json` above `from` declares and no package of the repository provides. Any other one may be
    /// a path alias or a package read from elsewhere.
    pub(crate) fn outside(&self, from: &str, specifier: &str) -> bool {
        if specifier.starts_with("node:") {
            return true;
        }
        if specifier.starts_with('#') {
            // every condition leads to a package that is outside
            let Some((value, _)) = self.internal(Path::new(from), specifier) else { return false };
            let mut targets = Vec::new();
            let mut stack = vec![value];
            while let Some(v) = stack.pop() {
                match v {
                    Json::Str(target) => targets.push(target),
                    Json::Arr(items) => stack.extend(items),
                    Json::Obj(entries) => stack.extend(entries.into_iter().map(|(_, v)| v)),
                    _ => {}
                }
            }
            return !targets.is_empty() && targets.iter().all(|t| !t.starts_with(['.', '#']) && self.outside(from, t));
        }
        if !is_package_specifier(specifier) {
            return false;
        }
        let mut segments = specifier.split('/');
        let first = segments.next().unwrap_or("");
        let name = if first.starts_with('@') { format!("{first}/{}", segments.next().unwrap_or("")) } else { first.to_owned() };
        if self.by_name.contains_key(&name) {
            return false;
        }
        let declared = Path::new(from).ancestors().skip(1).filter_map(|dir| self.manifests.get(dir)?.as_ref()).any(|manifest| {
            ["dependencies", "devDependencies", "peerDependencies", "optionalDependencies"].iter()
                .any(|section| manifest.get(section).and_then(|s| s.get(&name)).and_then(Json::as_str)
                    .is_some_and(|spec| !["workspace:", "file:", "link:", "portal:", "."].iter().any(|local| spec.starts_with(local))))
        });
        declared || PLATFORM.contains(&first)
    }

    /// the directory of the one package of the repository a specifier names (`@x/common/browser` →
    /// `packages/common`), whatever its `exports` lead to. When the root of a monorepo has the name of one of its packages, the
    /// root, with `false`: which of the two is meant is not told.
    pub(crate) fn directory(&self, specifier: &str) -> Option<(&Path, bool)> {
        if !is_package_specifier(specifier) {
            return None;
        }
        let mut segments = specifier.split('/');
        let first = segments.next()?;
        let name = if first.starts_with('@') { format!("{first}/{}", segments.next()?) } else { first.to_owned() };
        match self.by_name.get(&name).map(Vec::as_slice) {
            Some([dir]) => Some((dir, true)),
            Some(several) => several.iter().find(|outer| several.iter().all(|dir| dir.starts_with(outer))).map(|outer| (outer.as_path(), false)),
            None => None,
        }
    }

    fn read_workspaces(&mut self) {
        let mut found = Vec::new();
        for (root, manifest) in &self.manifests {
            let Some(manifest) = manifest else { continue };
            let patterns = workspace_patterns(root, manifest);
            if patterns.is_empty() {
                continue;
            }
            for dir in self.manifests.keys().filter(|d| *d != root) {
                let Some(below) = dir.strip_prefix(root).ok().and_then(Path::to_str) else { continue };
                let path: Vec<&str> = below.split('/').collect();
                let fits = |p: &str| {
                    let segments: Vec<&str> = p.trim_start_matches("./").trim_end_matches('/').split('/').collect();
                    pattern_matches(&segments, &path)
                };
                if patterns.iter().any(|p| !p.starts_with('!') && fits(p)) && !patterns.iter().any(|p| p.strip_prefix('!').is_some_and(fits)) {
                    found.push((dir.clone(), root.clone()));
                }
            }
        }
        // a workspace inside another: the nearest root
        found.sort_by_key(|(_, root)| root.components().count());
        self.members.extend(found);
    }

    /// The package and the package that asks for it belong to one workspace, and the version fits.
    fn linked(&self, owner: &Path, dir: &Path, range: &str) -> bool {
        let root = |d: &Path| self.members.get(d).map(PathBuf::as_path).or_else(|| self.members.values().any(|r| r == d).then_some(d)).map(Path::to_path_buf);
        let (Some(a), Some(b)) = (root(owner), self.members.get(dir)) else { return false };
        let version = self.manifests.get(dir).and_then(|m| m.as_ref()?.get("version")?.as_str());
        a == *b && match version {
            Some(version) => admits(range, version),
            // a private package has no version
            None => matches!(range, "*" | "" | "latest"),
        }
    }

    /// The module a specifier that is no path names, or None (not proven).
    pub(crate) fn resolve(&self, from: &str, specifier: &str, kind: Kind, is_module: &dyn Fn(&str) -> bool) -> Option<String> {
        if self.root.is_none() || !is_named(specifier) || specifier.contains('\\') || specifier.contains('%') {
            return None;
        }
        // the order of the TypeScript compiler: `paths` and `baseUrl`, `#name`, the package itself, the dependencies
        if let Some(found) = self.aliased(from, specifier, kind, is_module) {
            return Some(found);
        }
        if specifier.starts_with('#') {
            let (value, captured) = self.internal(Path::new(from), specifier)?;
            let (dir, _) = self.nearest(Path::new(from), &self.manifests)?;
            return self.in_modes(from, kind, |active, inactive| {
                condition_target(&value, captured.as_deref(), active, inactive, 0, &|target| {
                    if target.starts_with("./") { self.published(dir, target, from, kind, is_module) } else { self.package(from, target, kind, is_module) }
                })
            });
        }
        self.package(from, specifier, kind, is_module)
    }

    /// the entry of `imports` of the nearest `package.json`, and what its `*` stands for.
    fn internal(&self, from: &Path, specifier: &str) -> Option<(Json, Option<String>)> {
        let (_, manifest) = self.nearest(from, &self.manifests)?;
        let Json::Obj(entries) = manifest.as_ref()?.get("imports")? else { return None };
        let entries: Vec<(String, Json)> = entries.iter().filter(|(k, _)| k.starts_with('#')).cloned().collect();
        entry_of(&entries, specifier)
    }

    fn aliased(&self, from: &str, specifier: &str, kind: Kind, is_module: &dyn Fn(&str) -> bool) -> Option<String> {
        let (_, config) = self.nearest(Path::new(from), &self.configs)?;
        let at = |path: PathBuf| -> Option<String> {
            let path = normalize(&path)?;
            let typescript = is_typescript(from) || kind == Kind::Type;
            // a directory with a `package.json` is a package
            if let Some(Some(manifest)) = self.manifests.get(&path) {
                if let Some(found) = self.main_or_subpath(&path, manifest, ".", typescript, kind, is_module) {
                    return Some(found);
                }
            }
            let package = self.nearest(&path, &self.manifests).map_or_else(PathBuf::new, |(dir, _)| dir.to_path_buf());
            self.module_of(&package, &path, typescript, kind, is_module)
        };
        if let Some((base, keys)) = &config.paths {
            let entries: Vec<(String, Json)> = keys.iter().map(|(k, targets)| (k.clone(), Json::Arr(targets.iter().cloned().map(Json::Str).collect()))).collect();
            if let Some((Json::Arr(targets), captured)) = entry_of(&entries, specifier) {
                let found = targets.iter().filter_map(Json::as_str).find_map(|target| {
                    at(base.join(match &captured {
                        Some(c) => target.replacen('*', c, 1),
                        None => target.to_owned(),
                    }))
                });
                if found.is_some() {
                    return found;
                }
            }
        }
        let base = config.base_url.as_ref().filter(|_| is_typescript(from) || config.javascript)?;
        if specifier.starts_with(['#', '@', '~']) || PLATFORM.contains(&specifier.split('/').next().unwrap_or("")) {
            return None;
        }
        at(base.join(specifier))
    }

    /// The format of the importer decides `import` / `require`; when unsure, both must agree. Calls `target` with the
    /// active and the inactive conditions.
    fn in_modes(&self, from: &str, kind: Kind, target: impl Fn(&[&str], &[&str]) -> Target) -> Option<String> {
        let from_path = Path::new(from);
        let config = self.nearest(from_path, &self.configs).map(|(_, c)| c.clone()).unwrap_or_default();
        let typescript = is_typescript(from) || kind == Kind::Type;
        let modes: Vec<bool> = match kind {
            Kind::Require => vec![false],
            Kind::Import | Kind::Type => {
                let nearest_type = self.nearest(from_path, &self.manifests).and_then(|(_, m)| m.as_ref()?.get("type")?.as_str().map(str::to_owned));
                if from.ends_with(".mts") || from.ends_with(".mjs") || !is_typescript(from) && !from.ends_with(".cjs") || nearest_type.as_deref() == Some("module") || config.module_resolution.as_deref() == Some("bundler") {
                    vec![true]
                } else if from.ends_with(".cts") || from.ends_with(".cjs") {
                    vec![false]
                } else {
                    vec![true, false]
                }
            }
        };
        let mut results = HashSet::new();
        for esm in modes {
            let mut active: Vec<&str> = vec![if esm { "import" } else { "require" }];
            let mut inactive: Vec<&str> = vec![if esm { "require" } else { "import" }];
            if typescript {
                active.push("types");
                active.extend(config.custom_conditions.iter().map(String::as_str));
            } else {
                inactive.push("types");
            }
            results.insert(match target(&active, &inactive) {
                Target::Found(module) => Some(module),
                _ => None,
            });
        }
        match results.into_iter().collect::<Vec<_>>().as_slice() {
            [Some(module)] => Some(module.clone()),
            _ => None,
        }
    }

    /// The module of the file a package publishes at `target` (`./dist/a.js`).
    fn published(&self, package_dir: &Path, target: &str, from: &str, kind: Kind, is_module: &dyn Fn(&str) -> bool) -> Option<String> {
        let typescript = is_typescript(from) || kind == Kind::Type;
        normalize(&package_dir.join(target)).filter(|t| t.starts_with(package_dir)).and_then(|t| self.module_of(package_dir, &t, typescript, kind, is_module))
    }

    /// The module of a package specifier, or None (not proven).
    fn package(&self, from: &str, specifier: &str, kind: Kind, is_module: &dyn Fn(&str) -> bool) -> Option<String> {
        if !is_package_specifier(specifier) {
            return None;
        }
        let from_path = Path::new(from);
        // name and subpath
        let mut segments = specifier.split('/');
        let first = segments.next()?;
        let name = if first.starts_with('@') { format!("{first}/{}", segments.next()?) } else { first.to_owned() };
        let rest: Vec<&str> = segments.collect();
        if name.split('/').chain(rest.iter().copied()).any(|s| s.is_empty() || s == "." || s == ".." || s == "node_modules")
            || specifier.contains('\\')
            || specifier.contains('%')
        {
            return None;
        }
        let subpath = if rest.is_empty() { ".".to_owned() } else { format!("./{}", rest.join("/")) };
        let (owner_dir, owner) = self.nearest(from_path, &self.manifests)?;
        let owner = owner.as_ref()?;
        let package_dir = if owner.get("name").and_then(Json::as_str) == Some(name.as_str()) {
            // self-reference: only with `exports`
            owner.get("exports")?;
            owner_dir.to_path_buf()
        } else {
            let [dir] = self.by_name.get(&name).map(Vec::as_slice)? else { return None };
            // a workspace keeps the dependencies all its packages share in the root
            let declared = |manifest: &Json| {
                ["dependencies", "devDependencies", "peerDependencies", "optionalDependencies"]
                    .iter()
                    .filter_map(|section| manifest.get(section)?.get(&name)?.as_str().map(str::to_owned))
                    .collect::<Vec<_>>()
            };
            let mut ranges = declared(owner);
            if let (true, Some(root)) = (ranges.is_empty(), self.members.get(owner_dir)) {
                ranges = self.manifests.get(root).and_then(Option::as_ref).map(declared).unwrap_or_default();
            }
            let proven = !ranges.is_empty()
                && ranges.iter().all(|spec| {
                    spec.strip_prefix("workspace:").is_some_and(|range| !range.starts_with('.') && !range.contains('/') && !range.contains('@'))
                        || self.linked(owner_dir, dir, spec)
                });
            if !proven {
                return None;
            }
            dir.clone()
        };
        let config = self.nearest(from_path, &self.configs).map(|(_, c)| c.clone()).unwrap_or_default();
        if matches!(config.module_resolution.as_deref(), Some("node" | "node10" | "classic")) {
            return None;
        }
        let manifest = self.manifests.get(&package_dir)?.as_ref()?;
        match manifest.get("exports") {
            Some(exports) => self.in_modes(from, kind, |active, inactive| {
                exports_target(exports, &subpath, active, inactive, &|target| target.starts_with("./").then(|| self.published(&package_dir, target, from, kind, is_module)).flatten())
            }),
            None => self.main_or_subpath(&package_dir, manifest, &subpath, is_typescript(from) || kind == Kind::Type, kind, is_module),
        }
    }

    fn main_or_subpath(&self, package_dir: &Path, manifest: &Json, subpath: &str, typescript: bool, kind: Kind, is_module: &dyn Fn(&str) -> bool) -> Option<String> {
        if subpath != "." {
            let base = normalize(&package_dir.join(subpath)).filter(|t| t.starts_with(package_dir))?;
            return self.module_of(package_dir, &base, typescript, kind, is_module);
        }
        let mut fields = vec!["main", "module"];
        if typescript {
            fields.extend(["types", "typings"]);
        }
        let mut present = false;
        let mut found = HashSet::new();
        for field in fields {
            let Some(value) = manifest.get(field).and_then(Json::as_str) else { continue };
            present = true;
            if let Some(module) = normalize(&package_dir.join(value)).filter(|t| t.starts_with(package_dir)).and_then(|t| self.module_of(package_dir, &t, typescript, kind, is_module)) {
                found.insert(module);
            }
        }
        if !present {
            return self.module_of(package_dir, &package_dir.join("index"), typescript, kind, is_module);
        }
        match found.into_iter().collect::<Vec<_>>().as_slice() {
            [module] => Some(module.clone()),
            _ => None,
        }
    }

    /// the module of a published path (extensions, `index`, then the one source file).
    fn module_of(&self, package_dir: &Path, target: &Path, typescript: bool, kind: Kind, is_module: &dyn Fn(&str) -> bool) -> Option<String> {
        let path = target.to_str()?;
        let mut candidates = Vec::new();
        let declarations = kind == Kind::Type;
        if let Some(stem) = path.strip_suffix(".js").filter(|_| typescript) {
            candidates.extend([format!("{stem}.ts"), format!("{stem}.tsx")]);
            if declarations {
                candidates.push(format!("{stem}.d.ts"));
            }
            candidates.push(path.to_owned());
        } else if let Some(stem) = path.strip_suffix(".mjs").filter(|_| typescript) {
            candidates.push(format!("{stem}.mts"));
            if declarations {
                candidates.push(format!("{stem}.d.mts"));
            }
            candidates.push(path.to_owned());
        } else if let Some(stem) = path.strip_suffix(".cjs").filter(|_| typescript) {
            candidates.push(format!("{stem}.cts"));
            if declarations {
                candidates.push(format!("{stem}.d.cts"));
            }
            candidates.push(path.to_owned());
        } else {
            candidates.push(path.to_owned());
            if !OUTPUT_EXTENSIONS.iter().chain(SOURCE_EXTENSIONS.iter()).any(|e| path.ends_with(e)) {
                for suffix in [".ts", ".tsx", ".mts", ".cts", ".js", ".jsx", ".mjs", ".cjs"] {
                    candidates.push(format!("{path}{suffix}"));
                }
                if declarations {
                    candidates.push(format!("{path}.d.ts"));
                }
                for suffix in [".ts", ".tsx", ".js", ".mjs", ".cjs"] {
                    candidates.push(format!("{path}/index{suffix}"));
                }
            }
        }
        // a declaration file is never the value of an import: only its source decides
        if let Some(found) = candidates.into_iter().filter(|c| declarations || ![".d.ts", ".d.mts", ".d.cts"].iter().any(|e| c.ends_with(e))).find(|c| is_module(c)) {
            return Some(found);
        }
        // the published file is not in the repository: its one source file
        let mut sources = BTreeSet::new();
        for (out, src) in self.out_maps.get(package_dir).into_iter().flatten() {
            let Ok(rest) = target.strip_prefix(out) else { continue };
            let rest = rest.to_str()?;
            let stem = OUTPUT_EXTENSIONS.iter().find_map(|e| rest.strip_suffix(e)).unwrap_or(rest);
            if stem.is_empty() {
                continue;
            }
            for extension in SOURCE_EXTENSIONS {
                let candidate = src.join(format!("{stem}{extension}"));
                if let Some(candidate) = candidate.to_str().filter(|c| is_module(c)) {
                    sources.insert(candidate.to_owned());
                }
            }
        }
        match sources.into_iter().collect::<Vec<_>>().as_slice() {
            [source] => Some(source.clone()),
            _ => None,
        }
    }
}

/// the target of `subpath` in `exports` with the active and the known-inactive conditions.
fn exports_target(exports: &Json, subpath: &str, active: &[&str], inactive: &[&str], module: &dyn Fn(&str) -> Option<String>) -> Target {
    let map: Vec<(String, Json)> = match exports {
        Json::Obj(entries) => {
            let dotted = entries.iter().filter(|(k, _)| k.starts_with('.')).count();
            if dotted == 0 {
                vec![(".".to_owned(), exports.clone())]
            } else if dotted == entries.len() {
                entries.clone()
            } else {
                return Target::Stop;
            }
        }
        other => vec![(".".to_owned(), other.clone())],
    };
    match entry_of(&map, subpath) {
        Some((value, captured)) => condition_target(&value, captured.as_deref(), active, inactive, 0, module),
        None => Target::NoMatch,
    }
}

/// The entry of a name: the key itself, else the pattern with one `*` that fits best (Node's PATTERN_KEY_COMPARE: longer
/// prefix, then longer key), with what the `*` stands for.
fn entry_of(map: &[(String, Json)], name: &str) -> Option<(Json, Option<String>)> {
    if let Some((_, value)) = map.iter().find(|(k, _)| k == name && !k.contains('*')) {
        return Some((value.clone(), None));
    }
    let mut best: Option<(&str, &Json, String)> = None;
    for (key, value) in map {
        let Some((prefix, suffix)) = key.split_once('*') else { continue };
        if suffix.contains('*') || key.ends_with('/') {
            continue;
        }
        // the captured part is never empty
        if name.len() > prefix.len() + suffix.len() && name.starts_with(prefix) && name.ends_with(suffix) {
            let captured = name[prefix.len()..name.len() - suffix.len()].to_owned();
            let better = match &best {
                None => true,
                Some((other, _, _)) => {
                    let other_prefix = other.split_once('*').map(|(p, _)| p.len()).unwrap_or(other.len());
                    prefix.len() > other_prefix || (prefix.len() == other_prefix && key.len() > other.len())
                }
            };
            if better {
                best = Some((key, value, captured));
            }
        }
    }
    best.map(|(_, value, captured)| (value.clone(), Some(captured)))
}

/// the first condition that holds decides. A condition of the project itself proves the file of the
/// repository it leads to; those of the environment must all lead to one file.
fn condition_target(value: &Json, captured: Option<&str>, active: &[&str], inactive: &[&str], depth: usize, module: &dyn Fn(&str) -> Option<String>) -> Target {
    if depth > 32 {
        return Target::Stop;
    }
    match value {
        Json::Str(target) => {
            // a bare name is a package: only `imports` may lead there
            if !target.starts_with("./") && !is_package_specifier(target) {
                return Target::Stop;
            }
            let target = match captured {
                Some(c) => target.replace('*', c),
                None => target.clone(),
            };
            if target.split('/').any(|s| s == ".." || s == "node_modules") {
                return Target::Stop;
            }
            module(&target).map_or(Target::Missing, Target::Found)
        }
        // the first entry that is a target
        Json::Arr(items) => items.iter().map(|item| condition_target(item, captured, active, inactive, depth + 1, module)).find(|t| !matches!(t, Target::Stop | Target::NoMatch)).unwrap_or(Target::Stop),
        Json::Obj(entries) => {
            let (mut environment, mut project): (Vec<Target>, Vec<String>) = (Vec::new(), Vec::new());
            let mut last = Target::NoMatch;
            for (key, nested) in entries {
                if inactive.contains(&key.as_str()) {
                    continue;
                }
                let found = condition_target(nested, captured, active, inactive, depth + 1, module);
                if key == "default" || active.contains(&key.as_str()) {
                    // built declarations that are not in the repository say nothing of the value
                    if found == Target::NoMatch || key == "types" && found == Target::Missing {
                        continue;
                    }
                    last = found;
                    break;
                }
                if ENVIRONMENTS.contains(&key.as_str()) {
                    environment.push(found);
                } else if let Target::Found(file) = found {
                    if !project.contains(&file) {
                        project.push(file);
                    }
                }
            }
            if !environment.is_empty() {
                let mut all: Vec<Target> = environment;
                all.extend(project.into_iter().map(Target::Found));
                if last != Target::NoMatch {
                    all.push(last);
                }
                return if matches!(all[0], Target::Found(_)) && all.iter().all(|t| *t == all[0]) { all.swap_remove(0) } else { Target::Stop };
            }
            match (&project[..], &last) {
                ([], _) => last,
                ([one], Target::Found(other)) if one != other => Target::Stop,
                ([one], _) => Target::Found(one.clone()),
                _ => Target::Stop,
            }
        }
        _ => Target::Stop,
    }
}
