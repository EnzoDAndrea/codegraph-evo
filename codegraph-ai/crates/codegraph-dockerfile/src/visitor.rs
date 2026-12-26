// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Rewrites the visitor to build a stage and instruction model
//   (DockerEntry) with stage aliases, per-stage instruction names and FROM/COPY --from references, instead of one
//   FunctionEntity per directive.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! AST visitor for Dockerfile directives.
//!
//! every FROM is a
//! stage, every other instruction an entry named `<stage>.<KEYWORD>[k]`; `FROM <stage>`
//! and `COPY --from=<stage>` reference earlier stages of the same file. The
//! instruction's full source text is kept in `body_prefix`.

use codegraph_parser_api::truncate_body_prefix;
use std::collections::HashMap;
use tree_sitter::Node;

pub struct DockerEntry {
    pub name: String,
    pub kind: &'static str,
    pub signature: String,
    pub body_prefix: Option<String>,
    pub line_start: usize,
    pub line_end: usize,
    pub defines: Vec<String>,
    /// `FROM` base image or `COPY --from` source as written.
    pub from: Option<String>,
    pub copy_from: Option<String>,
    pub parent: Option<usize>,
}

pub(crate) struct DockerfileVisitor<'a> {
    pub source: &'a [u8],
    pub entries: Vec<DockerEntry>,
    /// (source entry, target stage entry) references.
    pub references: Vec<(usize, usize)>,
    line_starts: Vec<usize>,
}

impl<'a> DockerfileVisitor<'a> {
    pub fn new(source: &'a [u8]) -> Self {
        let mut line_starts = vec![0];
        line_starts.extend(source.iter().enumerate().filter(|(_, b)| **b == b'\n').map(|(i, _)| i + 1));
        Self { source, entries: Vec::new(), references: Vec::new(), line_starts }
    }

    fn node_text(&self, node: Node) -> String {
        node.utf8_text(self.source).unwrap_or("").to_string()
    }

    /// Instructions are top-level siblings; stages are the segments between FROMs.
    pub fn visit_node(&mut self, root: Node) {
        let mut cursor = root.walk();
        let instructions: Vec<Node> = root.children(&mut cursor).filter(|c| c.kind().ends_with("_instruction")).collect();
        // Stage name (lowercase) -> entry; stage indexes by position.
        let mut stages: Vec<usize> = Vec::new();
        let mut aliases: HashMap<String, usize> = HashMap::new();
        let mut counters: HashMap<String, usize> = HashMap::new();
        let mut current: Option<usize> = None;
        for node in instructions {
            let keyword = self.keyword(node);
            let text = self.node_text(node);
            let line_start = node.start_position().row + 1;
            let line_end = self.content_end_line(node).unwrap_or(line_start);
            if keyword == "FROM" {
                let mut cursor = node.walk();
                let alias = node.children(&mut cursor).find(|c| c.kind() == "image_alias").map(|a| self.node_text(a));
                let mut cursor = node.walk();
                let base = node.children(&mut cursor).find(|c| c.kind() == "image_spec").map(|b| self.node_text(b));
                let name = alias.clone().unwrap_or_else(|| format!("stage[{}]", stages.len()));
                let index = self.push(name, "stage", &text, line_start, line_end, None);
                self.entries[index].from = base.clone();
                if let Some(target) = base.and_then(|b| aliases.get(&b.to_lowercase()).copied()) {
                    self.references.push((index, target));
                }
                stages.push(index);
                if let Some(alias) = alias {
                    aliases.insert(alias.to_lowercase(), index);
                }
                counters.clear();
                current = Some(index);
                continue;
            }
            let counter = counters.entry(keyword.clone()).or_insert(0);
            let name = match current {
                Some(stage) => format!("{}.{keyword}[{counter}]", self.entries[stage].name),
                None => format!("{keyword}[{counter}]"),
            };
            *counter += 1;
            let index = self.push(name, "instruction", &text, line_start, line_end, current);
            if let Some(stage) = current {
                self.entries[stage].line_end = self.entries[stage].line_end.max(line_end);
            }
            self.entries[index].defines = self.defines(node, &keyword);
            if keyword == "COPY" {
                if let Some(from) = self.copy_from(node) {
                    let target = if from.chars().all(|c| c.is_ascii_digit()) {
                        from.parse::<usize>().ok().and_then(|i| stages.get(i).copied())
                    } else {
                        aliases.get(&from.to_lowercase()).copied()
                    };
                    // A stage cannot copy from itself (BuildKit: circular dependency).
                    match target.filter(|t| Some(*t) != current) {
                        Some(target) => self.references.push((index, target)),
                        None => self.entries[index].copy_from = Some(from),
                    }
                }
            }
        }
    }

    fn push(&mut self, name: String, kind: &'static str, text: &str, line_start: usize, line_end: usize, parent: Option<usize>) -> usize {
        let trimmed = text.trim();
        self.entries.push(DockerEntry {
            name,
            kind,
            signature: trimmed.lines().next().unwrap_or("").to_string(),
            body_prefix: Some(truncate_body_prefix(trimmed).to_string()),
            line_start,
            line_end,
            defines: Vec::new(),
            from: None,
            copy_from: None,
            parent,
        });
        self.entries.len() - 1
    }

    /// Keyword as written (first token), upper-cased.
    fn keyword(&self, node: Node) -> String {
        node.child(0).map(|k| self.node_text(k).to_uppercase()).unwrap_or_else(|| {
            node.kind().strip_suffix("_instruction").unwrap_or("").to_uppercase()
        })
    }

    /// Names defined by ARG (`K`, `K=V`) and ENV (`K=V`, `K V`).
    fn defines(&self, node: Node, keyword: &str) -> Vec<String> {
        let mut cursor = node.walk();
        let children: Vec<Node> = node.children(&mut cursor).collect();
        match keyword {
            "ENV" => children
                .iter()
                .filter(|c| c.kind() == "env_pair")
                .filter_map(|p| p.named_child(0).map(|k| self.node_text(k)))
                .collect(),
            // Every `name` field; further names carry their separator in the token.
            "ARG" => {
                let mut cursor = node.walk();
                let names: Vec<String> = node
                    .children_by_field_name("name", &mut cursor)
                    .map(|n| self.node_text(n))
                    // the name is the last word (any characters up to `=`, as BuildKit)
                    .map(|t| t.split_whitespace().rfind(|w| *w != "\\").unwrap_or("").to_string())
                    .collect();
                names
            }
            _ => Vec::new(),
        }
    }

    /// Value of a `--from=…` flag.
    fn copy_from(&self, node: Node) -> Option<String> {
        let mut cursor = node.walk();
        let params: Vec<String> = node.children(&mut cursor).filter(|c| c.kind() == "param").map(|p| self.node_text(p)).collect();
        params.iter().find_map(|p| p.strip_prefix("--from=").map(str::to_string))
    }

    /// Last line holding non-whitespace content of `node`, comments excluded.
    fn content_end_line(&self, node: Node) -> Option<usize> {
        let end = self.content_end_byte(node)?;
        let trimmed = self.source[..end].iter().rposition(|b| !b.is_ascii_whitespace())?;
        Some(self.line_starts.partition_point(|start| *start <= trimmed))
    }

    /// Regex tokens of the grammar are hidden: the node's own end counts unless
    /// its last child is a comment.
    fn content_end_byte(&self, node: Node) -> Option<usize> {
        if node.kind() == "comment" {
            return None;
        }
        match node.child(node.child_count().saturating_sub(1)) {
            Some(last) if last.kind() == "comment" => {
                let mut cursor = node.walk();
                let end = node.children(&mut cursor).filter_map(|c| self.content_end_byte(c)).max();
                end
            }
            _ => Some(node.end_byte().min(self.source.len())),
        }
    }
}
