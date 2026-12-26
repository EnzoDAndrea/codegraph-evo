// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
// lexical call-site evidence.
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use codegraph_parser_api::ParserError;
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};
use tree_sitter::Node;

fn parts(node: Node<'_>) -> Vec<Node<'_>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor)
        .filter(|n| !matches!(n.kind(), "comment" | "meta_lit" | "old_meta_lit"))
        .collect()
}

fn text<'a>(node: Node<'_>, source: &'a [u8]) -> &'a str {
    if node.kind() == "sym_lit" {
        let start = parts(node)
            .first()
            .map(|n| n.start_byte())
            .unwrap_or(node.start_byte());
        std::str::from_utf8(&source[start..node.end_byte()]).unwrap_or("")
    } else {
        node.utf8_text(source).unwrap_or("")
    }
}

fn head<'a>(node: Node<'_>, source: &'a [u8]) -> Option<&'a str> {
    parts(node)
        .first()
        .filter(|n| n.kind() == "sym_lit")
        .map(|n| text(*n, source))
}

/// the metadata of a definition as `annotation_uses`: `^:k`, the keys of
/// `^{:k v}` (a `false`/`nil` value is no annotation) and `^Tag` (`:tag`, `target` = the tag) on the name, and with
/// `attr_map` the keys of the map written after the name (and docstring) before the parameters.
fn metadata_uses(node: Node<'_>, source: &[u8], element: &str, attr_map: bool) -> Option<String> {
    let children = parts(node);
    let name = *children.get(1).filter(|n| n.kind() == "sym_lit")?;
    let mut uses = Vec::new();
    let mut map_keys = |map: Node<'_>, uses: &mut Vec<Value>| {
        for pair in parts(map).chunks(2) {
            if let [key, value] = pair {
                if key.kind() != "kwd_lit" || matches!(text(*value, source), "false" | "nil") {
                    continue;
                }
                let mut u = json!({"element": element, "annotation": text(*key, source)});
                if text(*key, source) == ":tag" && value.kind() == "sym_lit" {
                    u["target"] = text(*value, source).into();
                }
                uses.push(u);
            }
        }
    };
    let mut cursor = name.walk();
    let metas: Vec<Node> = name.named_children(&mut cursor).filter(|m| matches!(m.kind(), "meta_lit" | "old_meta_lit")).collect();
    for meta in metas {
        let mut values = meta.walk();
        let values: Vec<Node> = meta.named_children(&mut values).collect();
        for value in values {
            match value.kind() {
                "kwd_lit" => uses.push(json!({"element": element, "annotation": text(value, source)})),
                "map_lit" => map_keys(value, &mut uses),
                "sym_lit" => uses.push(json!({"element": element, "annotation": ":tag", "target": text(value, source)})),
                _ => {}
            }
        }
    }
    if attr_map {
        for child in children.iter().skip(2) {
            match child.kind() {
                "str_lit" => continue,
                "map_lit" => {
                    map_keys(*child, &mut uses);
                    break;
                }
                _ => break,
            }
        }
    }
    (!uses.is_empty()).then(|| serde_json::to_string(&uses).unwrap())
}

/// The form a head names: `s/defrecord` and `defrecord+` declare as `defrecord` does.
fn form(op: Option<&str>) -> &str {
    let op = op.unwrap_or("");
    let name = if op.len() > 1 { op.rsplit('/').next().unwrap_or(op) } else { op };
    if name.len() > 1 { name.trim_end_matches('+') } else { name }
}

/// the index of the first method form of a form that declares methods: `(go [x] …)` in it is no call.
fn methods_from(op: Option<&str>) -> Option<usize> {
    Some(match form(op) {
        "reify" => 1,
        "extend-protocol" | "extend-type" | "specify" | "specify!" | "definterface" | "defprotocol" => 2,
        "proxy" | "defrecord" | "deftype" | "deftype*" | "def-abstract-type" => 3,
        _ => return None,
    })
}

/// The method forms among `nodes`, those of reader conditionals included: a name with its parameters or its arities
/// (`(Class/forName "[B")` names a type in `extend-protocol`).
fn method_forms<'a>(nodes: &[Node<'a>], source: &[u8], out: &mut Vec<Node<'a>>) {
    for node in nodes {
        let children = parts(*node);
        match node.kind() {
            "read_cond_lit" => method_forms(&children.iter().skip(1).step_by(2).copied().collect::<Vec<_>>(), source, out),
            "splicing_read_cond_lit" => children.iter().skip(1).step_by(2).for_each(|branch| method_forms(&parts(*branch), source, out)),
            "list_lit" if children.first().is_some_and(|n| n.kind() == "sym_lit") => {
                let arity = |n: &Node| n.kind() == "list_lit" && parts(*n).first().is_some_and(|v| v.kind() == "vec_lit");
                if children.get(1).is_some_and(|n| n.kind() == "vec_lit" || arity(n)) {
                    out.push(*node);
                }
            }
            _ => {}
        }
    }
}

/// Forms that evaluate a vector after them and bind nothing.
const EVALUATES: &[&str] = &[
    "=", "==", "not=", "<", ">", "<=", ">=", "conj", "cons", "concat", "into", "map", "mapv", "mapcat", "filter", "filterv", "remove", "reduce", "apply",
    "vec", "vector", "list", "set", "str", "count", "first", "second", "rest", "next", "last", "assoc", "assoc-in", "dissoc", "update", "update-in", "get",
    "get-in", "merge", "merge-with", "select-keys", "zipmap", "swap!", "reset!", "comp", "partial", "juxt", "identity", "some", "every?", "keep", "sort",
    "sort-by", "group-by", "println", "prn", "print", "pr-str", "ex-info", "atom", "and", "or", "not", "if", "if-not", "when", "when-not", "cond", "condp",
    "case", "do", "->", "->>", "some->", "some->>", "cond->", "cond->>", "doto", "is", "testing", "throw", "try", "finally", "recur", "new", "def", "defonce",
    "contains?", "nth", "interleave", "interpose", "vals", "keys", "seq", "doall", "dorun", "run!", "apply-to", "hash-map", "array-map", "assert",
];

fn inactive(node: Node<'_>, source: &[u8]) -> bool {
    matches!(node.kind(), "quoting_lit" | "var_quoting_lit" | "dis_expr")
        || (node.kind() == "list_lit" && matches!(head(node, source), Some("quote" | "comment")))
}

fn symbols(node: Node<'_>, source: &[u8], names: &mut HashSet<String>) {
    if node.kind() == "sym_lit" {
        let name = text(node, source);
        if name != "&" {
            names.insert(name.to_owned());
        }
        return;
    }
    for child in parts(node) {
        symbols(child, source, names);
    }
}

/// The parameters of a function form with one arity: `(defmethod m [:a :b] [x] …)` dispatches on the first vector.
fn parameters<'a>(node: Node<'_>, children: &[Node<'a>], source: &[u8]) -> Option<Node<'a>> {
    let skip = if form(head(node, source)) == "defmethod" { 3 } else { 0 };
    children.iter().skip(skip).find(|n| n.kind() == "vec_lit").copied()
}

fn bindings(
    node: Node<'_>,
    source: &[u8],
    names: &mut HashSet<String>,
    root: bool,
    include_dynamic: bool,
) {
    if inactive(node, source) {
        return;
    }
    if node.kind() == "syn_quoting_lit" {
        unquotes(node, source, &mut |n| {
            bindings(n, source, names, false, include_dynamic)
        });
        return;
    }
    let children = parts(node);
    let op = head(node, source);
    if !root
        && (node.kind() == "anon_fn_lit"
            || matches!(
                op,
                Some("fn" | "fn*" | "defn" | "defn-" | "defmacro" | "defmethod" | "defmulti")
            ))
    {
        return;
    }
    if root
        || (include_dynamic && op == Some("binding"))
        || matches!(
            op,
            Some(
                "let"
                    | "let*"
                    | "loop"
                    | "loop*"
                    | "for"
                    | "doseq"
                    | "dotimes"
                    | "with-open"
                    | "if-let"
                    | "when-let"
                    | "if-some"
                    | "when-some"
                    | "letfn"
            )
        )
    {
        let vector = if root { parameters(node, &children, source) } else { children.iter().find(|n| n.kind() == "vec_lit").copied() };
        if let Some(vector) = vector {
            let values = parts(vector);
            if root {
                symbols(vector, source, names);
            } else if op == Some("letfn") {
                for declaration in values {
                    if let Some(name) = parts(declaration).first() {
                        symbols(*name, source, names);
                    }
                }
            } else {
                for pair in values.chunks(2) {
                    if let Some(binding) = pair.first() {
                        symbols(*binding, source, names);
                    }
                }
            }
        }
    }
    for child in children {
        bindings(child, source, names, false, include_dynamic);
    }
}

/// the reader conditionals of a file, outermost first: the bytes of each and of its branches. Read once: `parent`
/// of a node walks down from the root, so asking it for each call of a deep file costs the cube of the depth.
#[derive(Default)]
struct ReaderConditionals(Vec<(usize, usize, Vec<(String, usize, usize)>)>);

impl ReaderConditionals {
    fn collect(&mut self, node: Node<'_>, source: &[u8]) {
        let children = parts(node);
        if matches!(node.kind(), "read_cond_lit" | "splicing_read_cond_lit") {
            let branches = children.chunks(2).map(|pair| {
                let (start, end) = pair.get(1).map_or((usize::MAX, 0), |b| (b.start_byte(), b.end_byte()));
                (text(pair[0], source).trim_start_matches(':').to_owned(), start, end)
            }).collect();
            self.0.push((node.start_byte(), node.end_byte(), branches));
        }
        for child in children {
            self.collect(child, source);
        }
    }

    /// The branches around `node`, outermost first (branch key, keys before it).
    fn around(&self, node: Node<'_>) -> Vec<crate::platform::Branch> {
        let (start, end) = (node.start_byte(), node.end_byte());
        self.0.iter().filter(|(s, e, _)| *s <= start && end <= *e)
            .filter_map(|(_, _, branches)| {
                let at = branches.iter().position(|(_, s, e)| *s <= start && end <= *e)?;
                Some((branches[at].0.clone(), branches[..at].iter().map(|b| b.0.clone()).collect()))
            }).collect()
    }
}

struct Declaration {
    branches: Vec<crate::platform::Branch>,
    id: NodeId,
    start: usize,
    end: usize,
    body_start: usize,
    name_range: Option<(usize, usize)>,
    name: String,
    local_name: Option<String>,
    bound: HashSet<String>,
    kind: &'static str,
}

struct SyntaxDeclaration<'a> {
    node: Node<'a>,
    kind: &'static str,
    parent_class: Option<String>,
    start_adjust: usize,
    local_head: bool,
}

fn collect_member<'a>(
    node: Node<'a>,
    source: &[u8],
    declarations: &mut Vec<SyntaxDeclaration<'a>>,
    kind: &'static str,
    class: &Option<String>,
    scopes: &LexicalScopes,
) {
    if inactive(node, source) {
        return;
    }
    if matches!(node.kind(), "read_cond_lit" | "splicing_read_cond_lit") {
        for pair in parts(node).chunks(2) {
            if let Some(branch) = pair.get(1) {
                if node.kind() == "splicing_read_cond_lit" {
                    for child in parts(*branch) {
                        collect_member(child, source, declarations, kind, class, scopes);
                    }
                } else {
                    collect_member(*branch, source, declarations, kind, class, scopes);
                }
            }
        }
        return;
    }
    let children = parts(node);
    if node.kind() == "list_lit"
        && children.first().is_some_and(|n| n.kind() == "sym_lit")
        && children.iter().skip(1).any(|n| n.kind() == "vec_lit")
    {
        declarations.push(SyntaxDeclaration {
            node,
            kind,
            parent_class: class.clone(),
            start_adjust: 0,
            local_head: false,
        });
        for body in children.into_iter().skip(1) {
            collect(body, source, declarations, scopes);
        }
    } else {
        collect(node, source, declarations, scopes);
    }
}

fn collect<'a>(
    node: Node<'a>,
    source: &[u8],
    declarations: &mut Vec<SyntaxDeclaration<'a>>,
    scopes: &LexicalScopes,
) {
    if inactive(node, source) {
        return;
    }
    if node.kind() == "syn_quoting_lit" {
        unquotes(node, source, &mut |n| {
            collect(n, source, declarations, scopes)
        });
        return;
    }
    let raw_op = head(node, source);
    let op = if raw_op == Some("fn") && scopes.blocked(node.start_byte(), node.end_byte(), "fn") {
        None
    } else {
        raw_op
    };
    if node.kind() == "list_lit" && matches!(op, Some("defprotocol" | "defrecord" | "deftype")) {
        let children = parts(node);
        let class = children.get(1).map(|n| text(*n, source).to_owned());
        let kind = if op == Some("defprotocol") {
            "protocol_method"
        } else if op == Some("defrecord") {
            "record_method"
        } else {
            "type_method"
        };
        for child in children.into_iter().skip(2) {
            collect_member(child, source, declarations, kind, &class, scopes);
        }
        return;
    }
    let kind = if node.kind() == "anon_fn_lit" {
        Some("closure")
    } else if node.kind() == "list_lit" {
        match op {
            Some("defn" | "defn-") => Some("declaration"),
            Some("defmacro") => Some("defmacro"),
            Some("defmethod") => Some("defmethod"),
            Some("defmulti") => Some("defmulti"),
            Some("fn" | "fn*") => Some("closure"),
            _ => None,
        }
    } else {
        None
    };
    if let Some(kind) = kind {
        declarations.push(SyntaxDeclaration {
            node,
            kind,
            parent_class: None,
            start_adjust: 0,
            local_head: false,
        });
    }
    if node.kind() == "anon_fn_lit" && matches!(op, Some("fn" | "fn*")) {
        declarations.push(SyntaxDeclaration {
            node,
            kind: "closure",
            parent_class: None,
            start_adjust: 1,
            local_head: false,
        });
    }
    if node.kind() == "list_lit" && op == Some("letfn") {
        for (index, child) in parts(node).into_iter().enumerate() {
            if index == 1 && child.kind() == "vec_lit" {
                for local in parts(child) {
                    if local.kind() == "list_lit" && head(local, source).is_some() {
                        declarations.push(SyntaxDeclaration {
                            node: local,
                            kind: "closure",
                            parent_class: None,
                            start_adjust: 0,
                            local_head: true,
                        });
                        for body in parts(local).into_iter().skip(1) {
                            collect(body, source, declarations, scopes);
                        }
                    }
                }
            } else {
                collect(child, source, declarations, scopes);
            }
        }
        return;
    }
    for child in parts(node) {
        collect(child, source, declarations, scopes);
    }
}

fn unquotes<'a>(node: Node<'a>, source: &[u8], visit: &mut impl FnMut(Node<'a>)) {
    // Quotes in a syntax-quote template do not suppress reader unquotes.
    if node.kind() == "dis_expr" {
        return;
    }
    if matches!(node.kind(), "unquoting_lit" | "unquote_splicing_lit") {
        for child in parts(node) {
            visit(child);
        }
    } else {
        for child in parts(node) {
            unquotes(child, source, visit);
        }
    }
}

fn declaration_signature(
    node: Node<'_>,
    source: &[u8],
    name: &str,
    kind: &str,
    skip: usize,
) -> String {
    let children = parts(node);
    let direct: Vec<_> = children
        .iter()
        .skip(skip)
        .filter(|n| n.kind() == "vec_lit")
        .copied()
        .collect();
    let parameters = if let Some(first) = direct.first() {
        if kind == "protocol_method" {
            direct
                .iter()
                .map(|n| text(*n, source))
                .collect::<Vec<_>>()
                .join(" ")
        } else {
            text(*first, source).to_owned()
        }
    } else {
        children
            .iter()
            .skip(skip)
            .filter_map(|arity| {
                if arity.kind() != "list_lit" {
                    return None;
                }
                parts(*arity)
                    .first()
                    .filter(|n| n.kind() == "vec_lit")
                    .map(|n| format!("({})", text(*n, source)))
            })
            .collect::<Vec<_>>()
            .join(" ")
    };
    format!("({kind} {name} {parameters})")
}

pub(crate) fn map_calls(
    source: &str,
    path: &Path,
    graph: &mut CodeGraph,
    file_id: NodeId,
    ids: &mut Vec<NodeId>,
) -> Result<(), ParserError> {
    let source = source.as_bytes();
    let mut parser = tree_sitter::Parser::new();
    parser
        .set_language(&tree_sitter_clojure::LANGUAGE.into())
        .map_err(|e| ParserError::ParseError(path.to_owned(), e.to_string()))?;
    let tree = parser.parse(source, None).ok_or_else(|| {
        ParserError::ParseError(path.to_owned(), "Missing syntax tree".to_owned())
    })?;
    let root = tree.root_node();
    let namespace = parts(root)
        .into_iter()
        .find(|n| head(*n, source) == Some("ns"))
        .and_then(|n| parts(n).get(1).map(|n| text(*n, source).to_owned()));
    // the namespace the file declares, for the cross-namespace bindings.
    if let Some(ns) = &namespace {
        graph
            .update_node_properties(file_id, PropertyMap::new().with("clojure_namespace", ns.clone()))
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
    }
    // metadata of `defprotocol`/`defrecord`/`deftype` on their Class node (same name and first line)
    for form in parts(root) {
        if form.kind() != "list_lit" || !matches!(head(form, source), Some("defprotocol" | "defrecord" | "deftype")) {
            continue;
        }
        let Some(uses) = metadata_uses(form, source, "type", false) else { continue };
        let name = text(parts(form)[1], source).to_owned();
        let line = (form.start_position().row + 1) as i64;
        let class = graph.iter_nodes().find_map(|(id, n)| {
            (n.node_type == NodeType::Class
                && n.properties.get_string("name") == Some(name.as_str())
                && n.properties.get_string("path") == Some(path.to_string_lossy().as_ref())
                && n.properties.get_int("line_start") == Some(line))
            .then_some(id)
        });
        if let Some(class) = class {
            graph
                .update_node_properties(class, PropertyMap::new().with("annotation_uses", uses))
                .map_err(|e| ParserError::GraphError(e.to_string()))?;
        }
    }
    let mut readers = ReaderConditionals::default();
    readers.collect(root, source);
    let mut scopes = LexicalScopes::default();
    scopes.functions = functions(root, source);
    scopes.ranges.push((0, source.len(), declared_by_macros(root, source)));
    scopes.collect(root, source);
    let mut nodes = Vec::new();
    collect(root, source, &mut nodes, &scopes);
    let mut declarations = Vec::new();
    let mut used = HashSet::new();
    let structural: HashSet<_> = nodes
        .iter()
        .filter(|d| d.node.kind() != "anon_fn_lit")
        .map(|d| d.node.start_byte())
        .chain(scopes.methods.iter().copied())
        .collect();
    for syntax in nodes {
        let node = syntax.node;
        let start = node.start_byte() + syntax.start_adjust;
        let anonymous = node.kind() == "anon_fn_lit" && syntax.start_adjust == 0;
        let list_form = node.kind() == "list_lit" || syntax.start_adjust > 0;
        let local_index = usize::from(!syntax.local_head);
        let children = parts(node);
        scopes.function(node, source, syntax.local_head, anonymous);
        let regular = syntax.kind != "closure";
        let method = syntax.parent_class.is_some();
        let name_token = if regular {
            children.get(usize::from(!method)).copied()
        } else {
            children
                .get(local_index)
                .filter(|n| n.kind() == "sym_lit" && list_form)
                .copied()
        };
        let name = if regular {
            text(children[usize::from(!method)], source).to_owned()
        } else {
            format!("<fn@{}>", start)
        };
        let existing = regular
            .then(|| {
                ids.iter().copied().find(|id| {
                    !used.contains(id)
                        && graph.get_node(*id).is_ok_and(|n| {
                            n.properties.get_string("name") == Some(name.as_str())
                                && n.properties.get_int("line_start")
                                    == Some((node.start_position().row + 1) as i64)
                        })
                })
            })
            .flatten();
        let kind = syntax.kind;
        let mut properties = PropertyMap::new()
            .with("name", name.clone())
            .with("path", path.display().to_string())
            .with("language", "clojure")
            .with("line_start", (node.start_position().row + 1) as i64)
            .with("line_end", (node.end_position().row + 1) as i64)
            .with("declaration_start_byte", start as i64)
            .with("declaration_end_byte", node.end_byte() as i64);
        properties = properties.with(
            "definition_kind",
            if kind == "declaration" {
                head(node, source).unwrap_or("defn")
            } else {
                kind
            },
        );
        if let Some(class) = &syntax.parent_class {
            properties = properties.with("parent_class", class.clone());
        }
        if kind == "defmacro" {
            properties = properties.with("is_macro", true);
        }
        if kind == "defmulti" || kind == "protocol_method" {
            properties = properties.with("is_abstract", true);
        }
        if kind == "defmethod" {
            if let Some(dispatch) = children.get(2) {
                properties = properties.with("dispatch_value", text(*dispatch, source).to_owned());
            }
        }
        if let Some(ns) = &namespace {
            properties = properties.with("namespace", ns.clone());
        }
        if !method && matches!(kind, "declaration" | "defmacro" | "defmulti") {
            if let Some(uses) = metadata_uses(node, source, "function", true) {
                properties = properties.with("annotation_uses", uses);
            }
        }
        // the platform of a definition in a reader conditional
        let branches = readers.around(node);
        if let Some((key, _)) = branches.last() {
            properties = properties
                .with("clojure_platform", key.clone())
                .with("clojure_reader_branches", serde_json::to_string(&branches).unwrap_or_default());
        }
        let id = if let Some(id) = existing {
            graph
                .update_node_properties(id, properties)
                .map_err(|e| ParserError::GraphError(e.to_string()))?;
            id
        } else {
            let signature = if (kind != "closure" || list_form) && kind != "defmulti" {
                let skip = if method || syntax.local_head {
                    1
                } else if kind == "closure" {
                    if children.get(1).is_some_and(|n| n.kind() == "sym_lit") {
                        2
                    } else {
                        1
                    }
                } else if kind == "defmethod" {
                    3
                } else {
                    2
                };
                declaration_signature(node, source, &name, kind, skip)
            } else {
                text(node, source).chars().take(160).collect::<String>()
            };
            properties = properties.with("signature", signature);
            if kind == "closure" {
                properties = properties.with("synthetic_kind", kind);
            }
            let id = graph
                .add_node(NodeType::Function, properties)
                .map_err(|e| ParserError::GraphError(e.to_string()))?;
            let parent = declarations
                .iter()
                .rev()
                .find(|d: &&Declaration| d.start < start && d.end >= node.end_byte())
                .map(|d| d.id)
                .or_else(|| {
                    syntax.parent_class.as_ref().and_then(|class| {
                        graph.iter_nodes().find_map(|(id, n)| {
                            (n.node_type == NodeType::Class
                                && n.properties.get_string("name") == Some(class.as_str())
                                && n.properties.get_string("path")
                                    == Some(path.to_string_lossy().as_ref())
                                && n.properties.get_int("line_start").is_some_and(|line| {
                                    line <= node.start_position().row as i64 + 1
                                })
                                && n.properties
                                    .get_int("line_end")
                                    .is_some_and(|line| line >= node.end_position().row as i64 + 1))
                            .then_some(id)
                        })
                    })
                })
                .unwrap_or(file_id);
            graph
                .add_edge(parent, id, EdgeType::Contains, PropertyMap::new())
                .map_err(|e| ParserError::GraphError(e.to_string()))?;
            ids.push(id);
            id
        };
        used.insert(id);
        let mut bound = HashSet::new();
        bindings(node, source, &mut bound, true, true);
        // Multi-arity parameters live in each arity list, not the defn's direct children.
        if regular && !children.iter().any(|n| n.kind() == "vec_lit") {
            for arity in children.iter().skip(2) {
                if let Some(vector) = parts(*arity).first().filter(|n| n.kind() == "vec_lit") {
                    symbols(*vector, source, &mut bound);
                }
            }
        }
        let local_name = (!regular && list_form)
            .then(|| {
                children
                    .get(local_index)
                    .filter(|n| n.kind() == "sym_lit")
                    .map(|n| text(*n, source).to_owned())
            })
            .flatten();
        if let Some(local_name) = &local_name {
            graph
                .update_node_properties(
                    id,
                    PropertyMap::new().with("local_binding_name", local_name.clone()),
                )
                .map_err(|e| ParserError::GraphError(e.to_string()))?;
        }
        let body_start = if kind == "defmulti" || kind == "protocol_method" {
            node.end_byte()
        } else if kind == "closure" && anonymous {
            node.start_byte()
        } else {
            children
                .iter()
                .find(|n| n.kind() == "vec_lit")
                .map(|n| n.start_byte())
                .unwrap_or(node.start_byte())
        };
        declarations.push(Declaration {
            branches,
            id,
            start,
            end: node.end_byte(),
            body_start,
            name_range: name_token.map(|n| (n.start_byte(), n.end_byte())),
            name,
            local_name,
            bound,
            kind,
        });
    }
    map_variables(
        root,
        source,
        path,
        graph,
        file_id,
        &declarations,
        &scopes,
        namespace.as_deref(),
    )?;
    let variable_names: HashSet<_> = graph
        .iter_nodes()
        .filter(|(_, n)| {
            n.node_type == NodeType::Variable
                && n.properties.get_string("path") == Some(path.to_string_lossy().as_ref())
        })
        .filter_map(|(_, n)| n.properties.get_string("name").map(str::to_owned))
        .collect();
    let mut sites = Vec::new();
    let mut values = Vec::new();
    calls(root, source, &mut sites, &mut values, &structural, &scopes);
    let applied: HashSet<usize> = sites.iter().map(|n| n.start_byte()).collect();
    values.retain(|n| !applied.contains(&n.start_byte()));
    let named: HashSet<usize> = values.iter().map(|n| n.start_byte()).collect();
    sites.extend(values);
    let mut unresolved: HashMap<NodeId, Vec<Value>> = HashMap::new();
    let mut named_values: HashMap<NodeId, Vec<Value>> = HashMap::new();
    let mut init = None;
    for node in sites {
        let owner = declarations
            .iter()
            .filter(|d| d.body_start <= node.start_byte() && d.end >= node.end_byte())
            .min_by_key(|d| d.end - d.start);
        let caller_id = if let Some(owner) = owner {
            owner.id
        } else if let Some(id) = init {
            id
        } else {
            let id = graph
                .add_node(
                    NodeType::Function,
                    PropertyMap::new()
                        .with("name", "<file-init>")
                        .with("path", path.display().to_string())
                        .with("language", "clojure")
                        .with("synthetic_kind", "file_initializer")
                        .with("line_start", 1i64)
                        .with(
                            "line_end",
                            source.iter().filter(|b| **b == b'\n').count() as i64 + 1,
                        )
                        .with("declaration_start_byte", 0i64)
                        .with("declaration_end_byte", source.len() as i64),
                )
                .map_err(|e| ParserError::GraphError(e.to_string()))?;
            graph
                .add_edge(file_id, id, EdgeType::Contains, PropertyMap::new())
                .map_err(|e| ParserError::GraphError(e.to_string()))?;
            ids.push(id);
            init = Some(id);
            id
        };
        let children = parts(node);
        let callee = if node.kind() == "sym_lit" {
            text(node, source).to_owned()
        } else {
            head(node, source).map(str::to_owned).unwrap_or_else(|| {
                children
                    .first()
                    .map(|n| text(*n, source).to_owned())
                    .unwrap_or_default()
            })
        };
        let local = if let Some((ns, name)) = callee.split_once('/') {
            if namespace.as_deref() == Some(ns) {
                Some(name)
            } else {
                None
            }
        } else {
            Some(callee.as_str())
        };
        let mut enclosing: Vec<_> = declarations
            .iter()
            .filter(|d| d.body_start <= node.start_byte() && d.end >= node.end_byte())
            .collect();
        enclosing.sort_by_key(|d| d.end - d.start);
        let lexical = enclosing.iter().find_map(|d| {
            if d.local_name.as_deref() == Some(callee.as_str()) {
                Some(Ok(d.id))
            } else if d.bound.contains(&callee) {
                Some(Err(()))
            } else {
                None
            }
        });
        let shadowed = matches!(lexical, Some(Err(())))
            || scopes.blocked(node.start_byte(), node.end_byte(), &callee)
            || node.kind() == "list_lit" && scopes.given_another_value(node.start_byte(), node.end_byte(), &callee);
        let all_candidates: Vec<_> = declarations
            .iter()
            .filter(|d| d.kind == "declaration" && Some(d.name.as_str()) == local)
            .collect();
        // a site read for one platform sees the definitions active for it; common code with
        // definitions in different reader-conditional branches only stays unresolved `platform_specific`
        let site_platform = crate::platform::of_site(&readers.around(node), &path.to_string_lossy());
        let candidates: Vec<_> = match &site_platform {
            Some(p) => all_candidates.iter().copied().filter(|d| crate::platform::active(&d.branches, p)).collect(),
            None => all_candidates.clone(),
        };
        let platform_specific = match &site_platform {
            Some(_) => candidates.is_empty() && !all_candidates.is_empty(),
            None => all_candidates.len() > 1 && all_candidates.iter().all(|d| !d.branches.is_empty()),
        };
        let competing_binding = local.is_some_and(|name| variable_names.contains(name))
            || declarations.iter().any(|d| {
                matches!(d.kind, "defmacro" | "defmulti" | "protocol_method")
                    && Some(d.name.as_str()) == local
            });
        let target = if let Some(Ok(closure)) = lexical {
            Some(closure)
        } else if !shadowed && !competing_binding && candidates.len() == 1 {
            Some(candidates[0].id)
        } else {
            None
        };
        let start_node = if node.kind() == "sym_lit" {
            parts(node).first().copied().unwrap_or(node)
        } else {
            node
        };
        let start = start_node.start_byte() + usize::from(node.kind() == "anon_fn_lit");
        let value = named.contains(&node.start_byte()) && node.kind() == "sym_lit";
        let site_id = format!("{}:{}:{}{}", path.display(), start, node.end_byte(), if value { ":value" } else { "" });
        let line = start_node.start_position().row + 1;
        let column =
            start_node.start_position().column + 1 + usize::from(node.kind() == "anon_fn_lit");
        let invocation_kind = if node.kind() == "sym_lit" {
            "threaded_step"
        } else {
            "list_invocation"
        };
        if let Some(target) = target.filter(|_| value) {
            let properties = PropertyMap::new()
                .with("reference_kind", "function_value")
                .with("resolver", "clojure_local_v1")
                .with("resolved_by", "clojure_local_v1")
                .with("resolution_status", "resolved_static")
                .with("reference_site_id", site_id)
                .with("line", line as i64)
                .with("column", column as i64)
                .with("start_byte", start as i64)
                .with("end_byte", node.end_byte() as i64)
                .with("binding", callee);
            graph
                .add_edge(caller_id, target, EdgeType::References, properties)
                .map_err(|e| ParserError::GraphError(e.to_string()))?;
        } else if let Some(target) = target {
            let properties = PropertyMap::new()
                .with("call_site_id", site_id)
                .with("call_site_start_byte", start as i64)
                .with("call_site_end_byte", node.end_byte() as i64)
                .with("call_site_line", line as i64)
                .with("call_site_column", column as i64)
                .with("call_site_end_line", (node.end_position().row + 1) as i64)
                .with(
                    "call_site_end_column",
                    (node.end_position().column + 1) as i64,
                )
                .with("is_direct", true)
                .with("invocation_kind", invocation_kind)
                .with("binding", callee)
                .with("resolver", "clojure_local_v1")
                .with("resolved_by", "clojure_local_v1")
                .with("resolution_status", "resolved_static")
                .with("resolver_evidence_version", 1i64);
            graph
                .add_edge(caller_id, target, EdgeType::Calls, properties)
                .map_err(|e| ParserError::GraphError(e.to_string()))?;
        } else {
            let mut site = json!({"callee":callee,"callerName":owner.map(|o|o.name.as_str()).unwrap_or("<file-init>"),
                "line":line,"column":column,"endLine":node.end_position().row+1,"endColumn":node.end_position().column+1,
                "startByte":start,"endByte":node.end_byte(),"callSiteId":site_id,"isDirect":false,"invocationKind":invocation_kind,
                "reason":if shadowed {"local_binding"} else if local.is_none() {"external_qualified_binding"} else {"unproven_binding_or_macro"}});
            if let Some(p) = &site_platform {
                site["clojurePlatform"] = json!(p);
            }
            if platform_specific && !shadowed && !competing_binding {
                site["reason"] = json!("platform_specific");
                if site_platform.is_none() {
                    site["candidates"] = json!(all_candidates.iter().map(|d| graph.get_node(d.id).ok().and_then(|n| n.properties.get_int("line_start"))).collect::<Vec<_>>());
                }
            }
            if value {
                // a local, or a name of clojure.core the file does not define or refer, is found nowhere
                if !shadowed {
                    named_values.entry(caller_id).or_default().push(site);
                }
                continue;
            }
            unresolved.entry(caller_id).or_default().push(site);
        }
    }
    for (owner, sites) in named_values {
        graph
            .update_node_properties(owner, PropertyMap::new().with("function_value_sites", serde_json::to_string(&sites).unwrap()))
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
    }
    for (owner, sites) in unresolved {
        let names: Vec<_> = sites
            .iter()
            .filter_map(|s| s["callee"].as_str())
            .map(str::to_owned)
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        graph
            .update_node_properties(
                owner,
                PropertyMap::new().with("unresolved_calls", names).with(
                    "unresolved_call_sites",
                    serde_json::to_string(&sites).unwrap(),
                ),
            )
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
    }
    Ok(())
}

#[derive(Default)]
struct LexicalScopes {
    ranges: Vec<(usize, usize, HashSet<String>)>,
    /// The variables given another value for a time (`with-redefs`, `binding`): a mention is still of the variable, a call runs
    /// the other value.
    redefined: Vec<(usize, usize, HashSet<String>)>,
    /// First byte of the lists that are the implementation of a method, or the name of a member: no calls.
    methods: HashSet<usize>,
    /// The names the file gives to functions: their forms evaluate their arguments.
    functions: HashSet<String>,
}

/// The names of the functions the file declares at its top.
fn functions(root: Node<'_>, source: &[u8]) -> HashSet<String> {
    parts(root).into_iter().filter(|n| n.kind() == "list_lit" && matches!(form(head(*n, source)), "defn" | "defn-"))
        .filter_map(|n| parts(n).get(1).map(|name| text(*name, source).to_owned())).collect()
}

fn binding_names(node: Node<'_>, source: &[u8]) -> HashSet<String> {
    let children = parts(node);
    if node.kind() == "sym_lit" {
        return [text(node, source).to_owned()]
            .into_iter()
            .filter(|n| n != "&")
            .collect();
    }
    let mut names = HashSet::new();
    if node.kind() == "map_lit" {
        for pair in children.chunks(2) {
            if pair.len() != 2 {
                continue;
            }
            let key = text(pair[0], source);
            if matches!(
                key.rsplit('/')
                    .next()
                    .unwrap_or(key)
                    .trim_start_matches(':'),
                "keys" | "syms" | "strs"
            ) {
                for value in parts(pair[1]) {
                    names.insert(
                        text(value, source)
                            .rsplit('/')
                            .next()
                            .unwrap_or("")
                            .trim_start_matches(':')
                            .to_owned(),
                    );
                }
            } else if key == ":as" {
                names.extend(binding_names(pair[1], source));
            } else if key != ":or" {
                names.extend(binding_names(pair[0], source));
            }
        }
    } else {
        // an expression in the vector (`[x (f 1)]`) binds nothing
        for child in children.into_iter().filter(|n| !matches!(n.kind(), "list_lit" | "anon_fn_lit")) {
            names.extend(binding_names(child, source));
        }
    }
    names
}

/// The names the file gives to something this parser does not read (`(deftest util …)`, `(s/defn util …)`, `(defstate util …)`):
/// a bare `util` of the file is that, not a function of the same name elsewhere.
fn declared_by_macros(root: Node<'_>, source: &[u8]) -> HashSet<String> {
    const READ: &[&str] = &["def", "defonce", "defn", "defn-", "defmacro", "defmulti", "defprotocol", "defrecord", "deftype"];
    parts(root).into_iter().filter(|n| n.kind() == "list_lit")
        .filter(|n| {
            let op = head(*n, source);
            form(op).starts_with("def") && form(op) != "defmethod" && !READ.contains(&op.unwrap_or(""))
        })
        .filter_map(|n| parts(n).get(1).filter(|name| name.kind() == "sym_lit").map(|name| text(*name, source).to_owned())).collect()
}

impl LexicalScopes {
    fn given_another_value(&self, start: usize, end: usize, name: &str) -> bool {
        self.redefined.iter().any(|(s, e, names)| *s <= start && *e >= end && names.contains(name))
    }

    fn blocked(&self, start: usize, end: usize, name: &str) -> bool {
        self.ranges
            .iter()
            .any(|(s, e, names)| *s <= start && *e >= end && names.contains(name))
    }

    fn function(&mut self, node: Node<'_>, source: &[u8], local_head: bool, anonymous: bool) {
        if anonymous {
            return;
        }
        let children = parts(node);
        // Each arity has its own parameters; declaration metadata isn't a binding.
        if let Some(vector) = parameters(node, &children, source) {
            self.ranges.push((
                vector.start_byte(),
                node.end_byte(),
                binding_names(vector, source),
            ));
        } else {
            let skip = if local_head
                || (matches!(head(node, source), Some("fn" | "fn*"))
                    && children.get(1).is_some_and(|n| n.kind() == "list_lit"))
            {
                1
            } else {
                2
            };
            for arity in children.iter().skip(skip) {
                if let Some(vector) = parts(*arity).first().filter(|n| n.kind() == "vec_lit") {
                    self.ranges.push((
                        vector.start_byte(),
                        arity.end_byte(),
                        binding_names(*vector, source),
                    ));
                }
            }
        }
    }

    fn sequential(&mut self, vector: Node<'_>, source: &[u8], end: usize) {
        for pair in parts(vector).chunks(2) {
            if pair.len() != 2 {
                continue;
            }
            let key = text(pair[0], source);
            if key == ":let" {
                self.sequential(pair[1], source, end);
            } else if !matches!(key, ":when" | ":while") {
                let names = binding_names(pair[0], source);
                self.ranges
                    .push((pair[0].start_byte(), pair[0].end_byte(), names.clone()));
                self.ranges.push((pair[1].end_byte(), end, names));
            }
        }
    }

    /// the method forms of the list, the names a macro binds in it and the members it names.
    fn members(&mut self, node: Node<'_>, children: &[Node<'_>], op: Option<&str>, source: &[u8]) {
        let end = node.end_byte();
        let name = form(op);
        if let Some(from) = methods_from(op) {
            let mut methods = Vec::new();
            method_forms(&children[from.min(children.len())..], source, &mut methods);
            for method in methods {
                self.methods.insert(method.start_byte());
                let arities = parts(method);
                // `(m [x] …)`, or `(m ([x] …) ([x y] …))`; the vector of `(let [y (f x)] …)` in a body is another matter
                let one = arities.get(1).filter(|n| n.kind() == "vec_lit").map(|v| (*v, method));
                let more = arities.iter().skip(1).filter(|n| one.is_none() && n.kind() == "list_lit");
                for (vector, arity) in one.into_iter().chain(more.filter_map(|a| Some((parts(*a).first().copied().filter(|v| v.kind() == "vec_lit")?, *a)))) {
                    self.ranges.push((vector.start_byte(), arity.end_byte(), binding_names(vector, source)));
                }
            }
            // the fields of a record or a type, in the bodies of its methods
            if let Some(fields) = children.get(2).filter(|n| n.kind() == "vec_lit" && name.starts_with("def")) {
                self.ranges.push((fields.start_byte(), end, binding_names(*fields, source)));
            }
            return;
        }
        match name {
            "." => {
                self.methods.extend(children.get(2).map(|n| n.start_byte()));
            }
            ".." => self.methods.extend(children.iter().skip(2).map(|n| n.start_byte())),
            "memfn" => self.methods.extend(children.iter().skip(1).map(|n| n.start_byte())),
            // `(as-> expr name …)`, `(catch Type name …)`, `(this-as name …)`
            "as->" | "catch" => {
                if let Some(bound) = children.get(2) {
                    self.ranges.push((bound.start_byte(), end, binding_names(*bound, source)));
                }
            }
            "this-as" => {
                if let Some(bound) = children.get(1) {
                    self.ranges.push((bound.start_byte(), end, binding_names(*bound, source)));
                }
            }
            "let" | "let*" | "loop" | "loop*" | "for" | "doseq" | "dotimes" | "with-open" | "if-let" | "when-let" | "if-some" | "when-some"
            | "letfn" | "defn" | "defn-" | "defmacro" | "defmethod" | "fn" | "fn*" | "defmulti" | "ns" if op == Some(name) => {}
            "binding" | "with-redefs" => {
                if let Some(vector) = children.get(1).filter(|n| n.kind() == "vec_lit") {
                    let names = parts(*vector).iter().step_by(2).map(|n| text(*n, source).to_owned()).collect();
                    self.redefined.push((vector.end_byte(), end, names));
                }
            }
            // any other head may be a macro that binds the names of its vector (`when-first`, `with-local-vars`, `s/defn`,
            // `go-loop`, `are`, a route of a web library): in the rest of the form they are proven to be nothing
            _ if !EVALUATES.contains(&op.unwrap_or("")) && !self.functions.contains(op.unwrap_or("")) => {
                for (i, vector) in children.iter().enumerate().filter(|(_, n)| n.kind() == "vec_lit") {
                    if i + 1 < children.len() {
                        self.ranges.push((vector.end_byte(), end, binding_names(*vector, source)));
                    }
                }
                if name.starts_with("def") || name == "fn" {
                    for arity in children.iter().skip(1).filter(|n| n.kind() == "list_lit") {
                        if let Some(vector) = parts(*arity).first().filter(|v| v.kind() == "vec_lit") {
                            self.ranges.push((vector.start_byte(), arity.end_byte(), binding_names(*vector, source)));
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn collect(&mut self, node: Node<'_>, source: &[u8]) {
        if inactive(node, source) {
            return;
        }
        if node.kind() == "syn_quoting_lit" {
            unquotes(node, source, &mut |n| self.collect(n, source));
            return;
        }
        let children = parts(node);
        let op = head(node, source);
        if node.kind() == "list_lit" && op == Some("ns") {
            return;
        }
        if matches!(node.kind(), "list_lit" | "anon_fn_lit")
            && matches!(
                op,
                Some("defn" | "defn-" | "defmacro" | "defmethod" | "fn" | "fn*")
            )
            && !(op == Some("fn") && self.blocked(node.start_byte(), node.end_byte(), "fn"))
        {
            self.function(node, source, false, false);
        }
        if node.kind() == "list_lit"
            && matches!(
                op,
                Some(
                    "let"
                        | "let*"
                        | "loop"
                        | "loop*"
                        | "for"
                        | "doseq"
                        | "dotimes"
                        | "with-open"
                        | "if-let"
                        | "when-let"
                        | "if-some"
                        | "when-some"
                )
            )
        {
            if let Some(vector) = children.get(1).filter(|n| n.kind() == "vec_lit") {
                let end = if matches!(op, Some("if-let" | "if-some")) {
                    children
                        .get(2)
                        .map(|n| n.end_byte())
                        .unwrap_or(node.end_byte())
                } else {
                    node.end_byte()
                };
                self.sequential(*vector, source, end);
            }
        }
        if node.kind() == "list_lit" && op == Some("letfn") {
            if let Some(vector) = children.get(1).filter(|n| n.kind() == "vec_lit") {
                let names = parts(*vector)
                    .into_iter()
                    .filter_map(|n| head(n, source).map(str::to_owned))
                    .collect();
                self.ranges.push((vector.start_byte(), node.end_byte(), names));
            }
        }
        if node.kind() == "list_lit" && op.is_some() {
            self.members(node, &children, op, source);
        }
        for child in children {
            self.collect(child, source);
        }
    }
}

fn map_variables(
    root: Node<'_>,
    source: &[u8],
    path: &Path,
    graph: &mut CodeGraph,
    file_id: NodeId,
    declarations: &[Declaration],
    scopes: &LexicalScopes,
    namespace: Option<&str>,
) -> Result<(), ParserError> {
    fn walk<'a>(
        node: Node<'a>,
        source: &[u8],
        definitions: bool,
        scopes: &LexicalScopes,
        visit: &mut impl FnMut(Node<'a>),
    ) {
        if inactive(node, source) {
            return;
        }
        if node.kind() == "syn_quoting_lit" {
            unquotes(node, source, &mut |n| {
                walk(n, source, definitions, scopes, visit)
            });
            return;
        }
        let raw_op = head(node, source);
        let op = if raw_op == Some("fn") && scopes.blocked(node.start_byte(), node.end_byte(), "fn")
        {
            None
        } else {
            raw_op
        };
        if node.kind() == "list_lit" && op == Some("ns") {
            return;
        }
        if definitions && node.kind() == "list_lit" && matches!(op, Some("def" | "defonce")) {
            visit(node);
        }
        if !definitions && node.kind() == "sym_lit" {
            visit(node);
            return;
        }
        let children = parts(node);
        for (index, child) in children.iter().copied().enumerate() {
            if !definitions
                && node.kind() == "list_lit"
                && matches!(op, Some("defn" | "defn-" | "defmacro"))
                && child.kind() == "map_lit"
                && !children[..index].iter().any(|n| n.kind() == "vec_lit")
            {
                continue;
            }
            if !definitions
                && node.kind() == "list_lit"
                && index == 1
                && child.kind() == "sym_lit"
                && matches!(
                    op,
                    Some("def" | "defonce" | "defn" | "defn-" | "fn" | "fn*" | "declare")
                )
            {
                continue;
            }
            walk(child, source, definitions, scopes, visit);
        }
    }
    let mut forms = Vec::new();
    walk(root, source, true, scopes, &mut |node| forms.push(node));
    let mut variables: HashMap<String, Vec<(NodeId, usize, usize)>> = HashMap::new();
    for form in forms {
        let children = parts(form);
        let Some(name) = children.get(1).filter(|n| n.kind() == "sym_lit") else {
            continue;
        };
        let name = text(*name, source).to_owned();
        let mut props = PropertyMap::new()
            .with("name", name.clone())
            .with("path", path.display().to_string())
            .with("owner_path", path.display().to_string())
            .with("language", "clojure")
            .with("definition_kind", head(form, source).unwrap().to_owned())
            .with("line_start", (form.start_position().row + 1) as i64)
            .with("line_end", (form.end_position().row + 1) as i64)
            .with("declaration_start_byte", form.start_byte() as i64)
            .with("declaration_end_byte", form.end_byte() as i64);
        if let Some(namespace) = namespace {
            props = props.with("namespace", namespace.to_owned());
        }
        // `(def f (fn …))`, `(def f (partial g 1))`: a call of f runs a function
        let function = children.last().is_some_and(|v| {
            v.kind() == "anon_fn_lit"
                || (v.kind() == "list_lit"
                    && matches!(head(*v, source), Some("fn" | "fn*" | "partial" | "comp" | "memoize" | "complement" | "constantly" | "juxt" | "fnil" | "every-pred" | "some-fn")))
        });
        if function {
            props = props.with("clojure_function_value", true);
        }
        if let Some(uses) = metadata_uses(form, source, "variable", false) {
            props = props.with("annotation_uses", uses);
        }
        let id = graph
            .add_node(NodeType::Variable, props)
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
        graph
            .add_edge(file_id, id, EdgeType::Contains, PropertyMap::new())
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
        variables
            .entry(name)
            .or_default()
            .push((id, form.start_byte(), form.end_byte()));
    }
    let mut references = Vec::new();
    walk(root, source, false, scopes, &mut |node| {
        references.push(node)
    });
    for node in references {
        if declarations
            .iter()
            .any(|d| d.name_range == Some((node.start_byte(), node.end_byte())))
        {
            continue;
        }
        let binding = text(node, source);
        let name = if let Some((ns, name)) = binding.split_once('/') {
            if Some(ns) != namespace {
                continue;
            }
            name
        } else {
            binding
        };
        let Some(candidates) = variables.get(name).filter(|v| v.len() == 1) else {
            continue;
        };
        let owner = declarations
            .iter()
            .filter(|d| d.start <= node.start_byte() && d.end >= node.end_byte())
            .min_by_key(|d| d.end - d.start);
        if scopes.blocked(node.start_byte(), node.end_byte(), binding) {
            continue;
        }
        let parent_variable = variables
            .values()
            .flatten()
            .filter(|(_, start, end)| *start <= node.start_byte() && *end >= node.end_byte())
            .min_by_key(|(_, start, end)| end - start)
            .map(|(id, _, _)| *id);
        let owner = owner.map(|d| d.id).or(parent_variable).unwrap_or(file_id);
        let start_node = parts(node).first().copied().unwrap_or(node);
        let start = start_node.start_byte();
        let props = PropertyMap::new()
            .with(
                "reference_site_id",
                format!("{}:{}:{}", path.display(), start, node.end_byte()),
            )
            .with("reference_site_start_byte", start as i64)
            .with("reference_site_end_byte", node.end_byte() as i64)
            .with(
                "reference_site_line",
                (start_node.start_position().row + 1) as i64,
            )
            .with(
                "reference_site_column",
                (start_node.start_position().column + 1) as i64,
            )
            .with("binding", binding.to_owned())
            .with("resolved_by", "clojure_var_v1")
            .with("resolution_status", "resolved_static");
        graph
            .add_edge(owner, candidates[0].0, EdgeType::References, props)
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
    }
    Ok(())
}

fn calls<'a>(
    node: Node<'a>,
    source: &[u8],
    sites: &mut Vec<Node<'a>>,
    // the symbols given as an argument or to a local
    values: &mut Vec<Node<'a>>,
    structural: &HashSet<usize>,
    scopes: &LexicalScopes,
) {
    if inactive(node, source) {
        return;
    }
    if node.kind() == "syn_quoting_lit" {
        unquotes(node, source, &mut |n| {
            calls(n, source, sites, values, structural, scopes)
        });
        return;
    }
    let children = parts(node);
    let raw_op = head(node, source);
    let op = if raw_op == Some("fn") && scopes.blocked(node.start_byte(), node.end_byte(), "fn") {
        None
    } else {
        raw_op
    };
    if node.kind() == "list_lit" && op == Some("ns") {
        return;
    }
    if node.kind() == "list_lit" || node.kind() == "anon_fn_lit" {
        let special = matches!(
            op,
            Some(
                "defn"
                    | "defn-"
                    | "fn"
                    | "fn*"
                    | "def"
                    | "defonce"
                    | "defmacro"
                    | "defmethod"
                    | "defmulti"
                    | "defprotocol"
                    | "defrecord"
                    | "deftype"
                    | "doto"
                    | "declare"
                    | "let"
                    | "let*"
                    | "letfn"
                    | "loop"
                    | "loop*"
                    | "recur"
                    | "if"
                    | "if-not"
                    | "if-let"
                    | "if-some"
                    | "when"
                    | "when-not"
                    | "when-let"
                    | "when-some"
                    | "cond"
                    | "case"
                    | "do"
                    | "try"
                    | "catch"
                    | "finally"
                    | "throw"
                    | "new"
                    | "set!"
                    | "quote"
                    | "var"
                    | "require"
                    | "use"
                    | "import"
                    | "->"
                    | "->>"
                    | "some->"
                    | "some->>"
                    | "cond->"
                    | "cond->>"
            )
        );
        if !special
            && !structural.contains(&node.start_byte())
            && !children.is_empty()
            && children[0].kind() != "vec_lit"
            && children[0].kind() != "kwd_lit"
        {
            sites.push(node);
            for (index, argument) in children.iter().enumerate().skip(1).filter(|(_, c)| c.kind() == "sym_lit") {
                // the member of `(. x name)`, the name a form such as `deftest` declares
                if scopes.methods.contains(&argument.start_byte()) || index == 1 && form(op).starts_with("def") {
                    continue;
                }
                // `(apply f args)` calls f
                if op == Some("apply") && index == 1 { sites.push(*argument) } else { values.push(*argument) }
            }
        }
        if matches!(op, Some("let" | "let*" | "loop" | "loop*" | "binding" | "when-let" | "if-let")) {
            if let Some(vector) = children.get(1).filter(|v| v.kind() == "vec_lit") {
                values.extend(parts(*vector).into_iter().skip(1).step_by(2).filter(|v| v.kind() == "sym_lit"));
            }
        }
        if op == Some("def") {
            values.extend(children.get(2).filter(|v| v.kind() == "sym_lit"));
        }
        if op == Some("case") {
            if let Some(test) = children.get(1) {
                calls(*test, source, sites, values, structural, scopes);
            }
            let branches = &children[children.len().min(2)..];
            for pair in branches.chunks(2) {
                if let Some(body) =
                    pair.get(1)
                        .or_else(|| if pair.len() == 1 { pair.first() } else { None })
                {
                    calls(*body, source, sites, values, structural, scopes);
                }
            }
            return;
        }
    }
    if matches!(
        op,
        Some("->" | "->>" | "some->" | "some->>" | "doto" | "cond->" | "cond->>")
    ) {
        for (index, step) in children.iter().enumerate().skip(2) {
            let eligible = !matches!(op, Some("cond->" | "cond->>")) || index % 2 == 1;
            if eligible && step.kind() == "sym_lit" {
                sites.push(*step);
            }
        }
    }
    for child in children {
        calls(child, source, sites, values, structural, scopes);
    }
}
