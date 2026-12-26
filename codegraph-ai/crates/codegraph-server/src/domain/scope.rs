// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
// Added by CodeGraph Manager, 2026-10-25:.
// SPDX-License-Identifier: Apache-2.0

//! Corpus filters of the search tools (`filters`): path globs, languages and declared path
//! categories, applied before selection and ranking. No filters means no change.

use globset::{Glob, GlobSet, GlobSetBuilder};
use serde_json::{json, Value};

const CATEGORIES: [&str; 5] = ["production", "test", "fixture", "generated", "unknown"];

/// Parsed `filters` argument.
#[derive(Default, Clone, Debug)]
pub(crate) struct Filters {
    include: Option<GlobSet>,
    exclude: Option<GlobSet>,
    languages: Option<Vec<String>>,
    categories: Option<Vec<String>>,
    raw: Value,
}

fn globs(value: &Value) -> Result<Option<GlobSet>, &'static str> {
    let Some(patterns) = value.as_array() else {
        return if value.is_null() { Ok(None) } else { Err("INDEX_ARGUMENT_INVALID") };
    };
    let mut builder = GlobSetBuilder::new();
    for pattern in patterns {
        let pattern = pattern.as_str().filter(|p| !p.is_empty() && p.len() <= 512).ok_or("INDEX_ARGUMENT_INVALID")?;
        builder.add(Glob::new(pattern).map_err(|_| "INDEX_ARGUMENT_INVALID")?);
    }
    builder.build().map(Some).map_err(|_| "INDEX_ARGUMENT_INVALID")
}

fn strings(value: &Value, allowed: Option<&[&str]>) -> Result<Option<Vec<String>>, &'static str> {
    let Some(items) = value.as_array() else {
        return if value.is_null() { Ok(None) } else { Err("INDEX_ARGUMENT_INVALID") };
    };
    items
        .iter()
        .map(|item| {
            item.as_str()
                .filter(|s| !s.is_empty() && allowed.is_none_or(|allowed| allowed.contains(s)))
                .map(|s| s.to_ascii_lowercase())
                .ok_or("INDEX_ARGUMENT_INVALID")
        })
        .collect::<Result<Vec<_>, _>>()
        .map(Some)
}

impl Filters {
    /// `args.filters`, absent or null for none; an invalid shape is an invalid argument.
    pub(crate) fn parse(args: &Value) -> Result<Self, &'static str> {
        let raw = args.get("filters").cloned().unwrap_or(Value::Null);
        if raw.is_null() {
            return Ok(Self::default());
        }
        let object = raw.as_object().ok_or("INDEX_ARGUMENT_INVALID")?;
        if object.keys().any(|k| !["includePaths", "excludePaths", "languages", "categories"].contains(&k.as_str())) {
            return Err("INDEX_ARGUMENT_INVALID");
        }
        Ok(Self {
            include: globs(&raw["includePaths"])?,
            exclude: globs(&raw["excludePaths"])?,
            languages: strings(&raw["languages"], None)?,
            categories: strings(&raw["categories"], Some(&CATEGORIES))?,
            raw,
        })
    }

    pub(crate) fn active(&self) -> bool {
        !self.raw.is_null()
    }

    /// Whether a relative path (and its language, when known) is in the requested corpus.
    pub(crate) fn admits(&self, relative_path: &str, language: Option<&str>) -> bool {
        if !self.active() {
            return true;
        }
        let path = relative_path.trim_start_matches("./");
        if self.include.as_ref().is_some_and(|g| !g.is_match(path)) {
            return false;
        }
        if self.exclude.as_ref().is_some_and(|g| g.is_match(path)) {
            return false;
        }
        if let Some(languages) = &self.languages {
            let admitted = match language {
                Some(language) => languages.contains(&language.to_ascii_lowercase()),
                None => path.rsplit_once('.').is_some_and(|(_, ext)| {
                    let ext = ext.to_ascii_lowercase();
                    languages.contains(&ext) || extension_language(&ext).is_some_and(|l| languages.iter().any(|x| x == l))
                }),
            };
            if !admitted {
                return false;
            }
        }
        if let Some(categories) = &self.categories {
            if !categories.iter().any(|c| c == category(path)) {
                return false;
            }
        }
        true
    }

    /// Declared filters and classification rules, for the response.
    pub(crate) fn describe(&self) -> Value {
        json!({"filters": self.raw, "appliedBefore": "selection_and_ranking", "categoryRules": CATEGORY_RULES})
    }
}

const CATEGORY_RULES: &str = "test: path segment test/tests/__tests__, or .test./.spec./_test./_spec. or test_*.py file; \
fixture: segment fixtures/__fixtures__/testdata/__snapshots__, or artifacts under test/tests/__tests__/testing/spec; \
generated: segment generated/__generated__, .generated., _pb2.py, .pb.go, .min.js; otherwise production; \
empty path: unknown; languages: the node language, for text files the extension or its language name \
(py python, rs rust, ts/tsx typescript, js/jsx/mjs/cjs javascript, ...)";

/// language of a file extension when the corpus entry has no node language.
fn extension_language(ext: &str) -> Option<&'static str> {
    Some(match ext {
        "py" | "pyi" => "python",
        "rs" => "rust",
        "ts" | "tsx" | "mts" | "cts" => "typescript",
        "js" | "jsx" | "mjs" | "cjs" => "javascript",
        "go" => "go",
        "java" => "java",
        "kt" | "kts" => "kotlin",
        "c" | "h" => "c",
        "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" | "c++" | "h++" | "tcc" | "tpp" | "txx" | "ipp" | "inl" | "ixx" | "cppm" => "cpp",
        "cs" => "csharp",
        "rb" => "ruby",
        "php" => "php",
        "swift" => "swift",
        "scala" => "scala",
        "sh" | "bash" => "bash",
        "yaml" | "yml" => "yaml",
        "toml" => "toml",
        "css" => "css",
        "md" => "markdown",
        "json" => "json",
        _ => return None,
    })
}

/// a graph path relative to the served snapshot root (`CODEGRAPH_WORKSPACE_ROOT`);
/// a path outside it (local engine) is kept as indexed, without its leading `/`.
pub(crate) fn relative_path(path: &str) -> String {
    let root = std::env::var("CODEGRAPH_WORKSPACE_ROOT").unwrap_or_default();
    let root = root.trim_end_matches('/');
    if !root.is_empty() {
        if let Some(rest) = path.strip_prefix(root).and_then(|r| r.strip_prefix('/')) {
            return rest.to_owned();
        }
    }
    path.trim_start_matches('/').to_owned()
}

/// declared category of a relative path.
pub(crate) fn category(path: &str) -> &'static str {
    if path.is_empty() {
        return "unknown";
    }
    let lower = path.to_ascii_lowercase();
    let segments: Vec<&str> = lower.split(['/', '\\']).collect();
    let file = segments.last().copied().unwrap_or("");
    let dirs = &segments[..segments.len().saturating_sub(1)];
    let test_dir = dirs.iter().any(|s| matches!(*s, "test" | "tests" | "__tests__"));
    let artifact_parent = dirs.iter().any(|s| matches!(*s, "test" | "tests" | "__tests__" | "testing" | "spec"));
    if dirs.iter().any(|s| matches!(*s, "generated" | "__generated__"))
        || file.contains(".generated.")
        || file.ends_with("_pb2.py")
        || file.ends_with(".pb.go")
        || file.ends_with(".min.js")
    {
        return "generated";
    }
    if dirs.iter().any(|s| matches!(*s, "fixtures" | "__fixtures__" | "testdata" | "__snapshots__"))
        || (artifact_parent && dirs.contains(&"artifacts"))
    {
        return "fixture";
    }
    if test_dir
        || file.contains(".test.")
        || file.contains(".spec.")
        || file.contains("_test.")
        || file.contains("_spec.")
        || (file.starts_with("test_") && file.ends_with(".py"))
    {
        return "test";
    }
    "production"
}
