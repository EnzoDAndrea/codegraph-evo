// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Maps TOML entries to Variable nodes with dotted key paths, adds
//   Cargo manifest properties (workspace inheritance, dependency tables) and rewrites the tests.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Mapper for converting TOML IR to CodeGraph nodes and edges
//!
//! tables, array-of-table elements and pairs become
//! `Variable` nodes contained by their nearest declared table (or the file).

use codegraph::{CodeGraph, EdgeType, NodeType, PropertyMap};
use codegraph_parser_api::{FileInfo, ParserError};
use std::path::Path;
use std::time::Duration;

use crate::extractor::TomlIR;

pub fn ir_to_graph(
    ir: &TomlIR,
    graph: &mut CodeGraph,
    file_path: &Path,
) -> Result<FileInfo, ParserError> {
    let module = &ir.module;
    let mut props = PropertyMap::new()
        .with("name", module.name.clone())
        .with("path", module.path.clone())
        .with("language", module.language.clone())
        .with("line_count", module.line_count as i64);
    let cargo = file_path.file_name().is_some_and(|n| n == "Cargo.toml");
    if cargo {
        props = cargo_manifest_properties(ir, props);
    }
    let file_id = graph
        .add_node(NodeType::CodeFile, props)
        .map_err(|e| ParserError::GraphError(e.to_string()))?;

    let path = file_path.display().to_string();
    let mut ids = Vec::with_capacity(ir.entries.len());
    for entry in &ir.entries {
        let mut props = PropertyMap::new()
            .with("name", entry.name.clone())
            .with("key", entry.key.clone())
            .with("path", path.clone())
            .with("language", "toml")
            .with("signature", entry.signature.clone())
            .with("line_start", entry.line_start as i64)
            .with("line_end", entry.line_end as i64)
            .with("value_kind", entry.value_kind);
        if let Some(ref body) = entry.body_prefix {
            props = props.with("body_prefix", body.clone());
        }
        if let Some(target) = cargo.then(|| cargo_workspace_ref(entry)).flatten() {
            props = props.with("cargo_workspace_ref", target);
        }
        let id = graph
            .add_node(NodeType::Variable, props)
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
        ids.push(id);
    }
    // A parent table may be declared after its child: nodes first, then Contains.
    for (entry, &id) in ir.entries.iter().zip(ids.iter()) {
        let container = entry.parent.map_or(file_id, |parent| ids[parent]);
        graph
            .add_edge(container, id, EdgeType::Contains, PropertyMap::new())
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
    }

    Ok(FileInfo {
        file_path: file_path.to_path_buf(),
        file_id,
        functions: Vec::new(),
        classes: Vec::new(),
        traits: Vec::new(),
        imports: Vec::new(),
        parse_time: Duration::ZERO,
        line_count: module.line_count,
        byte_count: 0,
    })
}

/// fields of `[package]` Cargo lets a member inherit from `[workspace.package]`.
const INHERITABLE_PACKAGE_FIELDS: &[&str] = &[
    "authors", "categories", "description", "documentation", "edition", "exclude", "homepage", "include", "keywords",
    "license", "license-file", "publish", "readme", "repository", "rust-version", "version",
];

const DEPENDENCY_TABLES: &[&str] =
    &["dependencies", "dev-dependencies", "build-dependencies", "dev_dependencies", "build_dependencies"];

/// the qualified name of the `[workspace.*]` key a `… .workspace = true` pair
/// of a Cargo manifest inherits.
fn cargo_workspace_ref(entry: &crate::visitor::TomlEntry) -> Option<String> {
    if entry.value_kind != "boolean" || entry.body_prefix.as_deref() != Some("true") {
        return None;
    }
    let segments: Vec<&str> = entry.segments.as_ref()?.iter().map(String::as_str).collect();
    let target: Vec<&str> = match segments.as_slice() {
        ["package", field, "workspace"] if INHERITABLE_PACKAGE_FIELDS.contains(field) => {
            vec!["workspace", "package", field]
        }
        [deps, name, "workspace"] | ["target", _, deps, name, "workspace"] if DEPENDENCY_TABLES.contains(deps) => {
            vec!["workspace", "dependencies", name]
        }
        ["lints", "workspace"] => vec!["workspace", "lints"],
        _ => return None,
    };
    Some(target.iter().fold(String::new(), |path, segment| crate::visitor::join_key(&path, segment)))
}

/// JSON array of strings (the crate has no runtime JSON dependency).
fn json_array(items: &[String]) -> String {
    let items: Vec<String> = items.iter().map(|item| crate::visitor::json_string(item)).collect();
    format!("[{}]", items.join(","))
}

/// what the cross-file pass needs to find a member's workspace root.
fn cargo_manifest_properties(ir: &TomlIR, mut props: PropertyMap) -> PropertyMap {
    let strings = |path: &[&str]| -> Vec<String> {
        ir.entries
            .iter()
            .filter(|e| e.segments.as_ref().is_some_and(|s| s.iter().map(String::as_str).eq(path.iter().copied())))
            .flat_map(|e| e.strings.iter().cloned())
            .collect()
    };
    let root = ir.entries.iter().any(|e| e.segments.as_ref().and_then(|s| s.first()).is_some_and(|s| s == "workspace"));
    if root {
        props = props
            .with("cargo_workspace_root", true)
            .with("cargo_workspace_members", json_array(&strings(&["workspace", "members"])))
            .with("cargo_workspace_exclude", json_array(&strings(&["workspace", "exclude"])));
    }
    let pointer = ir.entries.iter().find(|e| {
        e.value_kind == "string" && e.segments.as_ref().is_some_and(|s| s.len() == 2 && s[0] == "package" && s[1] == "workspace")
    });
    if let Some(dir) = pointer.and_then(|e| e.strings.first()) {
        props = props.with("cargo_package_workspace", dir.clone());
    }
    // `path` dependencies (they make workspace members, `find_path_deps`)
    let paths: Vec<String> = ir
        .entries
        .iter()
        .filter(|e| e.value_kind == "string")
        .filter(|e| {
            let segments: Vec<&str> = e.segments.as_deref().unwrap_or_default().iter().map(String::as_str).collect();
            matches!(segments.as_slice(), [deps, _, "path"] | ["target", _, deps, _, "path"] if DEPENDENCY_TABLES.contains(deps))
        })
        .filter_map(|e| e.strings.first().cloned())
        .collect();
    if !paths.is_empty() {
        props = props.with("cargo_path_dependencies", json_array(&paths));
    }
    // dependencies inherited with `workspace = true` (Cargo reads them after
    // inheritance in `find_path_deps`) and, on a root, the `path` of each `[workspace.dependencies]` entry
    let inherited: Vec<String> = ir
        .entries
        .iter()
        .filter(|e| e.value_kind == "boolean" && e.body_prefix.as_deref() == Some("true"))
        .filter_map(|e| {
            let segments: Vec<&str> = e.segments.as_deref().unwrap_or_default().iter().map(String::as_str).collect();
            match segments.as_slice() {
                [deps, name, "workspace"] | ["target", _, deps, name, "workspace"] if DEPENDENCY_TABLES.contains(deps) => {
                    Some((*name).to_owned())
                }
                _ => None,
            }
        })
        .collect();
    if !inherited.is_empty() {
        props = props.with("cargo_inherited_dependencies", json_array(&inherited));
    }
    if root {
        let workspace_paths: Vec<String> = ir
            .entries
            .iter()
            .filter(|e| e.value_kind == "string")
            .filter_map(|e| {
                let segments: Vec<&str> = e.segments.as_deref().unwrap_or_default().iter().map(String::as_str).collect();
                match segments.as_slice() {
                    ["workspace", "dependencies", name, "path"] => e
                        .strings
                        .first()
                        .map(|path| format!("{}:{}", crate::visitor::json_string(name), crate::visitor::json_string(path))),
                    _ => None,
                }
            })
            .collect();
        if !workspace_paths.is_empty() {
            props = props.with("cargo_workspace_dependency_paths", format!("{{{}}}", workspace_paths.join(",")));
        }
    }
    props
}
