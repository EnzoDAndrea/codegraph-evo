// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
// static libspecs and their physical provenance.
use codegraph_parser_api::ImportRelation;
use serde::Serialize;
use serde_json::{json, Value};
use tree_sitter::Node;

#[derive(Default)]
pub(crate) struct ImportEvidence {
    pub sites: Vec<ImportSite>,
    pub unresolved: Vec<Value>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ImportSite {
    pub module: String,
    pub alias: Option<String>,
    pub symbols: Vec<String>,
    /// `:rename {name local}`: (local, name)
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub renames: Vec<(String, String)>,
    /// `:refer :all`, `:use` without `:only`: every public name but these
    #[serde(skip_serializing_if = "Option::is_none")]
    pub all_except: Option<Vec<String>>,
    pub kind: String,
    pub conditions: Vec<String>,
    pub start_byte: usize,
    pub end_byte: usize,
    pub line: usize,
    pub column: usize,
}

fn parts(node: Node<'_>) -> Vec<Node<'_>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor)
        .filter(|n| !matches!(n.kind(), "comment" | "meta_lit" | "old_meta_lit"))
        .collect()
}

struct Collector<'a> {
    source: &'a [u8],
    namespace: String,
    conditions: Vec<String>,
    relations: Vec<ImportRelation>,
    evidence: ImportEvidence,
}

impl Collector<'_> {
    fn text(&self, node: Node<'_>) -> String {
        let start = if node.kind() == "sym_lit" {
            parts(node)
                .first()
                .map(|n| n.start_byte())
                .unwrap_or(node.start_byte())
        } else {
            node.start_byte()
        };
        String::from_utf8_lossy(&self.source[start..node.end_byte()]).into_owned()
    }

    fn head(&self, node: Node<'_>) -> Option<String> {
        parts(node)
            .first()
            .filter(|n| n.kind() == "sym_lit")
            .map(|n| self.text(*n).trim_start_matches("clojure.core/").to_owned())
    }

    fn name(&self, node: Node<'_>) -> Option<String> {
        match node.kind() {
            "sym_lit" => Some(self.text(node)),
            "str_lit" => serde_json::from_str(&self.text(node)).ok(),
            _ => None,
        }
    }

    fn branches<'a>(&self, node: Node<'a>) -> Vec<(String, Node<'a>)> {
        parts(node)
            .chunks(2)
            .filter_map(|pair| (pair.len() == 2).then(|| (self.text(pair[0]), pair[1])))
            .collect()
    }

    fn clause(&mut self, node: Node<'_>) {
        if matches!(node.kind(), "read_cond_lit" | "splicing_read_cond_lit") {
            for (feature, branch) in self.branches(node) {
                self.conditions.push(feature);
                if node.kind() == "splicing_read_cond_lit" {
                    for child in parts(branch) {
                        self.clause(child);
                    }
                } else {
                    self.clause(branch);
                }
                self.conditions.pop();
            }
            return;
        }
        let children = parts(node);
        let kind = children.first().map(|n| self.text(*n)).unwrap_or_default();
        if matches!(
            kind.as_str(),
            ":require" | ":use" | ":import" | ":require-macros" | ":use-macros"
        ) {
            for child in children.into_iter().skip(1) {
                self.spec(child, &kind, "", true);
            }
        }
    }

    fn spec(&mut self, node: Node<'_>, kind: &str, prefix: &str, literal: bool) {
        if matches!(node.kind(), "read_cond_lit" | "splicing_read_cond_lit") {
            for (feature, branch) in self.branches(node) {
                self.conditions.push(feature);
                if node.kind() == "splicing_read_cond_lit" {
                    for child in parts(branch) {
                        self.spec(child, kind, prefix, literal);
                    }
                } else {
                    self.spec(branch, kind, prefix, literal);
                }
                self.conditions.pop();
            }
            return;
        }
        if matches!(node.kind(), "quoting_lit") {
            for child in parts(node) {
                self.spec(child, kind, prefix, true);
            }
            return;
        }
        if node.kind() == "kwd_lit" {
            return;
        }
        if !literal && node.kind() != "str_lit" {
            self.evidence.unresolved.push(json!({"expression":self.text(node),"reason":"dynamic_libspec","kind":kind,"startByte":node.start_byte(),"endByte":node.end_byte(),"line":node.start_position().row+1,"column":node.start_position().column+1}));
            return;
        }
        if matches!(node.kind(), "sym_lit" | "str_lit") {
            if let Some(name) = self.name(node) {
                self.push(
                    format!("{prefix}{name}"),
                    None,
                    Vec::new(),
                    false,
                    kind,
                    node,
                );
                if let Some(site) = self.evidence.sites.last_mut().filter(|_| matches!(kind, ":use" | "use")) {
                    site.all_except = Some(Vec::new());
                }
            }
            return;
        }
        let children = parts(node);
        let Some(base) = children.first().and_then(|n| self.name(*n)) else {
            return;
        };
        let module = format!("{prefix}{base}");
        let java = matches!(kind, ":import" | "import");
        if java || node.kind() == "list_lit" {
            if children.len() == 1 {
                self.push(module, None, Vec::new(), false, kind, node);
            } else {
                for child in children.into_iter().skip(1) {
                    self.spec(child, kind, &format!("{module}."), true);
                }
            }
            return;
        }
        let mut alias = None;
        let mut symbols = Vec::new();
        let mut wildcard = false;
        let mut renames = Vec::new();
        let mut excluded = Vec::new();
        for pair in children[1..].chunks(2) {
            if pair.len() != 2 {
                continue;
            }
            match self.text(pair[0]).as_str() {
                ":as" | ":as-alias" | ":default" => alias = self.name(pair[1]),
                ":refer" | ":only" | ":refer-macros" => {
                    wildcard |= self.text(pair[1]) == ":all";
                    if pair[1].kind() == "vec_lit" {
                        symbols.extend(parts(pair[1]).into_iter().filter_map(|n| self.name(n)));
                    }
                }
                ":rename" => renames.extend(parts(pair[1]).chunks(2).filter(|p| p.len() == 2).filter_map(|p| Some((self.name(p[1])?, self.name(p[0])?)))),
                ":exclude" => excluded.extend(parts(pair[1]).into_iter().filter_map(|n| self.name(n))),
                _ => {}
            }
        }
        // a renamed name is known by its new name only
        symbols.retain(|s| !renames.iter().any(|(_, name)| name == s));
        excluded.extend(renames.iter().map(|(_, name)| name.clone()));
        let every = wildcard || matches!(kind, ":use" | "use") && !children[1..].iter().any(|c| self.text(*c) == ":only");
        self.push(module, alias, symbols, wildcard, kind, node);
        if let Some(site) = self.evidence.sites.last_mut() {
            site.renames = renames;
            site.all_except = every.then_some(excluded);
        }
    }

    fn push(
        &mut self,
        module: String,
        alias: Option<String>,
        symbols: Vec<String>,
        wildcard: bool,
        kind: &str,
        node: Node<'_>,
    ) {
        self.evidence.sites.push(ImportSite {
            module: module.clone(),
            alias: alias.clone(),
            symbols: symbols.clone(),
            renames: Vec::new(),
            all_except: None,
            kind: kind.to_owned(),
            conditions: self.conditions.clone(),
            start_byte: node.start_byte(),
            end_byte: node.end_byte(),
            line: node.start_position().row + 1,
            column: node.start_position().column + 1,
        });
        if let Some(relation) = self.relations.iter_mut().find(|r| r.imported == module) {
            relation.is_wildcard |= wildcard;
            if relation.alias.is_none() {
                relation.alias = alias;
            }
            for symbol in symbols {
                if !relation.symbols.contains(&symbol) {
                    relation.symbols.push(symbol);
                }
            }
        } else {
            self.relations.push(ImportRelation {
                importer: self.namespace.clone(),
                imported: module,
                symbols,
                is_wildcard: wildcard,
                alias,
            });
        }
    }

    fn walk(&mut self, node: Node<'_>, top_level: bool) {
        if matches!(
            node.kind(),
            "quoting_lit" | "syn_quoting_lit" | "var_quoting_lit" | "dis_expr"
        ) {
            return;
        }
        let children = parts(node);
        let op = self.head(node);
        if node.kind() == "list_lit" && matches!(op.as_deref(), Some("quote" | "comment")) {
            return;
        }
        if node.kind() == "list_lit" && op.as_deref() == Some("ns") {
            self.namespace = children
                .get(1)
                .map(|n| self.text(*n))
                .unwrap_or_else(|| "main".to_owned());
            for child in children.into_iter().skip(2) {
                self.clause(child);
            }
            return;
        }
        if node.kind() == "list_lit"
            && top_level
            && matches!(
                op.as_deref(),
                Some("require" | "use" | "import" | "require-macros" | "use-macros")
            )
        {
            let kind = op.as_deref().unwrap();
            for child in children.into_iter().skip(1) {
                self.spec(child, kind, "", kind == "import");
            }
            return;
        }
        let child_top = top_level
            && (matches!(
                node.kind(),
                "source" | "source_file" | "read_cond_lit" | "splicing_read_cond_lit"
            ) || op.as_deref() == Some("do"));
        for child in children {
            self.walk(child, child_top);
        }
    }
}

pub(crate) fn extract(root: Node<'_>, source: &[u8]) -> (Vec<ImportRelation>, ImportEvidence) {
    let mut collector = Collector {
        source,
        namespace: "main".to_owned(),
        conditions: Vec::new(),
        relations: Vec::new(),
        evidence: ImportEvidence::default(),
    };
    collector.walk(root, true);
    (collector.relations, collector.evidence)
}
