// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! the dune view of an OCaml project, read from the
//! `dune` files of the source tree (as `dune-project`): which stanza compiles a module, whether a library is wrapped,
//! and which modules are visible from another directory.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Kind {
    Library,
    Executable,
    Test,
}

/// A library, executable or test stanza of a `dune` file.
#[derive(Clone, Debug)]
pub(crate) struct Stanza {
    pub kind: Kind,
    /// The library name (`(name …)`), for a library.
    pub name: Option<String>,
    pub wrapped: bool,
    /// The directory of the `dune` file.
    pub owner: PathBuf,
    /// `(include_subdirs qualified)` in the owner: modules of subdirectories are qualified by them.
    pub qualified: bool,
    modules: Option<Vec<Sexp>>,
}

/// The stanza that compiles a module.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Member {
    /// Not in a directory managed by dune (no `dune` file with OCaml stanzas): as before.
    Unmanaged,
    /// A `(modules …)` field that cannot be evaluated (`(:include …)`).
    Unknown,
    /// In a managed directory that no stanza compiles.
    NotCompiled,
    Stanza(usize),
}

#[derive(Clone, Debug)]
enum Sexp {
    Atom(String),
    List(Vec<Sexp>),
}

fn parse(text: &str) -> Vec<Sexp> {
    let mut stack: Vec<Vec<Sexp>> = vec![Vec::new()];
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            ';' => {
                // `;` comment to the end of the line (`#;` datum comments are not used in dune files)
                for c in chars.by_ref() {
                    if c == '\n' {
                        break;
                    }
                }
            }
            '(' => stack.push(Vec::new()),
            ')' => {
                if stack.len() > 1 {
                    let list = stack.pop().unwrap();
                    stack.last_mut().unwrap().push(Sexp::List(list));
                }
            }
            '"' => {
                let mut s = String::new();
                while let Some(c) = chars.next() {
                    match c {
                        '\\' => {
                            if let Some(n) = chars.next() {
                                s.push(n);
                            }
                        }
                        '"' => break,
                        _ => s.push(c),
                    }
                }
                stack.last_mut().unwrap().push(Sexp::Atom(s));
            }
            c if c.is_whitespace() => {}
            c => {
                let mut s = String::from(c);
                while let Some(&n) = chars.peek() {
                    if n.is_whitespace() || n == '(' || n == ')' || n == ';' || n == '"' {
                        break;
                    }
                    s.push(n);
                    chars.next();
                }
                stack.last_mut().unwrap().push(Sexp::Atom(s));
            }
        }
    }
    stack.into_iter().next().unwrap_or_default()
}

fn head(s: &Sexp) -> Option<&str> {
    match s {
        Sexp::List(items) => match items.first() {
            Some(Sexp::Atom(a)) => Some(a),
            _ => None,
        },
        Sexp::Atom(_) => None,
    }
}

fn field<'a>(stanza: &'a [Sexp], name: &str) -> Option<&'a [Sexp]> {
    stanza[1..].iter().find_map(|s| match s {
        Sexp::List(items) if matches!(items.first(), Some(Sexp::Atom(a)) if a == name) => Some(&items[1..]),
        _ => None,
    })
}

/// A dune module name: a file stem or a `(modules …)` atom with its first letter in lower case.
pub(crate) fn module_key(name: &str) -> String {
    let mut chars = name.chars();
    chars.next().map(|c| c.to_lowercase().collect::<String>() + chars.as_str()).unwrap_or_default()
}

/// The ordered set language of `(modules …)` (names, `:standard`, `\`, nested lists); None when it cannot be
/// evaluated.
fn ordered_set(items: &[Sexp], standard: &HashSet<String>) -> Option<HashSet<String>> {
    let mut result = HashSet::new();
    let mut subtract = false;
    for item in items {
        let value = match item {
            Sexp::Atom(a) if a == "\\" => {
                subtract = true;
                continue;
            }
            Sexp::Atom(a) if a == ":standard" => standard.clone(),
            Sexp::Atom(a) if a.starts_with(':') => return None,
            Sexp::Atom(a) => HashSet::from([module_key(a)]),
            Sexp::List(list) => ordered_set(list, standard)?,
        };
        if subtract {
            result = &result - &value;
        } else {
            result.extend(value);
        }
    }
    Some(result)
}

struct DirDune {
    stanzas: Vec<usize>,
    /// `(include_subdirs unqualified|qualified)`: Some(qualified).
    include_subdirs: Option<bool>,
}

#[derive(Default)]
pub(crate) struct Dune {
    pub stanzas: Vec<Stanza>,
    dirs: HashMap<PathBuf, Option<DirDune>>,
    /// Module keys of the scope of an owner directory (the directory, and its subtree with `include_subdirs`).
    scopes: HashMap<PathBuf, HashSet<String>>,
    /// Members of each stanza: module key -> stanza, None when the owner's fields cannot be evaluated.
    members: HashMap<PathBuf, Option<HashMap<String, usize>>>,
}

fn source_modules(dir: &Path, recursive: bool, out: &mut HashSet<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if path.is_dir() {
            // dune ignores directories starting with `.` or `_`
            if recursive && !name.starts_with('.') && !name.starts_with('_') {
                source_modules(&path, true, out);
            }
        } else if let Some(stem) = name.strip_suffix(".ml").or_else(|| name.strip_suffix(".mli")) {
            out.insert(module_key(stem));
        }
    }
}

impl Dune {
    fn dir(&mut self, dir: &Path) -> bool {
        if !self.dirs.contains_key(dir) {
            let parsed = std::fs::read_to_string(dir.join("dune")).ok().map(|text| {
                let mut stanzas = Vec::new();
                let mut include_subdirs = None;
                let sexps = parse(&text);
                let qualified_mode = sexps.iter().find_map(|s| match s {
                    Sexp::List(items) if head(s) == Some("include_subdirs") => match items.get(1) {
                        Some(Sexp::Atom(m)) if m == "qualified" => Some(true),
                        Some(Sexp::Atom(m)) if m == "unqualified" => Some(false),
                        _ => None,
                    },
                    _ => None,
                });
                for s in &sexps {
                    let Sexp::List(items) = s else { continue };
                    let kind = match head(s) {
                        Some("library") => Kind::Library,
                        Some("executable" | "executables") => Kind::Executable,
                        Some("test" | "tests") => Kind::Test,
                        _ => continue,
                    };
                    // a library without `(name …)` is named by its `(public_name …)` when that is a module name
                    let atom = |f: &str| {
                        field(items, f).and_then(|v| match v.first() {
                            Some(Sexp::Atom(a)) => Some(a.clone()),
                            _ => None,
                        })
                    };
                    let name = atom("name").or_else(|| atom("public_name").filter(|p| p.chars().all(|c| c.is_alphanumeric() || c == '_')));
                    // `(wrapped (transition …))` keeps the unwrapped names available
                    let wrapped = !matches!(field(items, "wrapped"), Some([Sexp::Atom(a)]) if a == "false")
                        && !matches!(field(items, "wrapped"), Some([Sexp::List(_)]));
                    self.stanzas.push(Stanza {
                        kind,
                        name,
                        wrapped,
                        owner: dir.to_path_buf(),
                        qualified: qualified_mode == Some(true),
                        modules: field(items, "modules").map(|m| m.to_vec()),
                    });
                    stanzas.push(self.stanzas.len() - 1);
                }
                if !stanzas.is_empty() {
                    include_subdirs = qualified_mode;
                }
                DirDune { stanzas, include_subdirs }
            });
            self.dirs.insert(dir.to_path_buf(), parsed);
        }
        self.dirs[dir].as_ref().is_some_and(|d| !d.stanzas.is_empty())
    }

    /// The directory whose stanzas compile the modules of `dir`, and whether `dir` is reached through
    /// `include_subdirs` of an ancestor; None when dune does not manage `dir`.
    fn owner(&mut self, dir: &Path, project: &Path) -> Option<PathBuf> {
        if self.dir(dir) {
            return Some(dir.to_path_buf());
        }
        let mut cur = dir.parent();
        while let Some(d) = cur {
            if !d.starts_with(project) {
                break;
            }
            if self.dir(d) {
                return self.dirs[d].as_ref().and_then(|dd| dd.include_subdirs).map(|_| d.to_path_buf());
            }
            cur = d.parent();
        }
        None
    }

    fn members(&mut self, owner: &Path) -> Option<HashMap<String, usize>> {
        if !self.members.contains_key(owner) {
            let recursive = self.dirs[owner].as_ref().is_some_and(|d| d.include_subdirs.is_some());
            let scope = self.scopes.entry(owner.to_path_buf()).or_insert_with(|| {
                let mut out = HashSet::new();
                source_modules(owner, recursive, &mut out);
                out
            });
            let stanzas = self.dirs[owner].as_ref().map(|d| d.stanzas.clone()).unwrap_or_default();
            let mut members = Some(HashMap::new());
            let mut claimed = HashSet::new();
            let mut default = None;
            for &s in &stanzas {
                match &self.stanzas[s].modules {
                    Some(fields) => match ordered_set(fields, scope) {
                        Some(set) => {
                            for m in set {
                                claimed.insert(m.clone());
                                if let Some(map) = members.as_mut() {
                                    map.insert(m, s);
                                }
                            }
                        }
                        None => members = None,
                    },
                    None => default = Some(s),
                }
            }
            if let (Some(map), Some(s)) = (members.as_mut(), default) {
                for m in scope.iter().filter(|m| !claimed.contains(*m)) {
                    map.insert(m.clone(), s);
                }
            }
            self.members.insert(owner.to_path_buf(), members);
        }
        self.members[owner].clone()
    }

    /// The stanza that compiles the source file `path` of the dune project `project`.
    pub(crate) fn member(&mut self, path: &Path, project: &Path) -> Member {
        let Some(dir) = path.parent() else { return Member::Unmanaged };
        let Some(owner) = self.owner(dir, project) else { return Member::Unmanaged };
        let Some(stem) = path.file_name().and_then(|n| n.to_str()).and_then(|n| n.strip_suffix(".ml").or_else(|| n.strip_suffix(".mli")))
        else {
            return Member::Unmanaged;
        };
        match self.members(&owner) {
            None => Member::Unknown,
            Some(map) => match map.get(&module_key(stem)) {
                Some(&s) => Member::Stanza(s),
                None => Member::NotCompiled,
            },
        }
    }
}
