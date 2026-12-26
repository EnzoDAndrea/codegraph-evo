// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! a call through a local variable that holds one function (`val f = util _; f(1)`, `my $f = \&util;
//! $f->(1)`) reaches that function. It starts from the references of whose value is the whole initializer
//! of a variable, and holds only when the source proves it: in the function the variable is written nowhere else than in
//! that binding and in calls of it, after it and inside its block. Any other mention (another assignment, a parameter, an
//! argument, a capture by reference, a word in a string) leaves the calls open.
use super::function_values::{open_sites, write_open};
use codegraph::{CodeGraph, EdgeId, EdgeType, NodeId, NodeType, PropertyMap};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};

const RESOLVER: &str = "held_function_v1";
/// The sites a caller gave to this pass, for the next one.
const HELD: &str = "held_call_sites";
const LANGUAGES: &[&str] =
    &["scala", "swift", "dart", "php", "ruby", "groovy", "objc", "julia", "ocaml", "zig", "clojure", "solidity", "elixir", "erlang", "perl"];

/// Before the resolvers: the calls of the last pass are open again.
pub(crate) fn restore(graph: &mut CodeGraph, within: impl Fn(&str) -> bool) {
    let in_scope = |graph: &CodeGraph, id: NodeId| graph.get_node(id).is_ok_and(|n| n.properties.get_string("language").is_some_and(&within));
    let stale: Vec<EdgeId> = graph.iter_edges()
        .filter(|(_, e)| e.edge_type == EdgeType::Calls && e.properties.get_string("resolver") == Some(RESOLVER) && in_scope(graph, e.source_id)).map(|(id, _)| id).collect();
    for id in stale {
        let _ = graph.delete_edge(id);
    }
    let callers: Vec<(NodeId, PropertyMap)> = graph.iter_nodes()
        .filter(|(id, n)| n.properties.get_string(HELD).is_some_and(|s| s != "[]") && in_scope(graph, *id)).map(|(id, n)| (id, n.properties.clone())).collect();
    for (id, props) in callers {
        let mut sites = open_sites(&props);
        sites.extend(serde_json::from_str::<Vec<Value>>(props.get_string(HELD).unwrap_or("[]")).unwrap_or_default());
        write_open(graph, id, props.with(HELD, "[]"), sites);
    }
}

fn word(language: &str, c: char) -> bool {
    c.is_alphanumeric() || c == '_' || match language {
        "clojure" => "-?!*+'/<>=.".contains(c),
        "ocaml" => c == '\'',
        "ruby" => c == '@',
        _ => false,
    }
}

/// The variable whose initializer starts at the end of `before` (the text of the line up to it), with its `$`.
fn bound_name(language: &str, before: &str) -> Option<String> {
    if language == "clojure" {
        let name = before.trim_end();
        let at = name.rfind('[')?;
        let written = &name[at + 1..];
        return (name[..at].trim_end().ends_with("(let") && !written.is_empty() && written.chars().all(|c| word(language, c)) && before.len() > name.len()).then(|| written.to_owned());
    }
    // `\&util`, `&util`, `A.&util`, `lib.util`, `fun util/1`
    let mut text = before.trim_end_matches(|c: char| c.is_alphanumeric() || "_.:&\\".contains(c));
    if language == "erlang" {
        text = text.strip_suffix("fun ").or_else(|| before.strip_suffix("fun ")).unwrap_or(text);
    }
    let text = text.trim_end().strip_suffix('=')?;
    if text.ends_with(['=', '!', '<', '>', '+', '-', '*', '/', '|', '&', ':', '?', '%', '^', '.', '~']) {
        return None;
    }
    let mut text = text.trim_end();
    // `int (*f)(int)`
    if language == "objc" {
        let at = text.find("(*").or_else(|| text.find("(^"))?;
        let name: String = text[at + 2..].chars().take_while(|c| word(language, *c)).collect();
        return (!name.is_empty() && text[at + 2 + name.len()..].starts_with(")(") && text.ends_with(')') && !text.contains('=')).then_some(name);
    }
    // `let f: (Int) -> Int`
    if matches!(language, "scala" | "swift" | "zig" | "julia") {
        let from = ["val ", "let ", "var ", "const "].iter().filter_map(|k| text.rfind(k)).max().unwrap_or(0);
        if let Some(at) = text[from..].find(':') {
            text = text[..from + at].trim_end();
        }
    }
    let start = text.char_indices().rev().take_while(|(_, c)| word(language, *c)).last()?.0;
    let (rest, name) = (&text[..start], &text[start..]);
    if name.starts_with(|c: char| c.is_numeric()) {
        return None;
    }
    let keyword = |words: &[&str]| rest.split_whitespace().next_back().is_some_and(|w| words.contains(&w)) && rest.ends_with(char::is_whitespace);
    let statement = |before: &str| before.trim_end().is_empty() || before.trim_end().ends_with(['{', '}', ';']);
    let declared = match language {
        "scala" => keyword(&["val"]),
        "swift" => keyword(&["let", "var"]),
        "zig" => keyword(&["const", "var"]),
        "ocaml" => keyword(&["let"]),
        "perl" => rest.strip_suffix("my $").is_some_and(statement),
        "php" => rest.strip_suffix('$').is_some_and(statement),
        "julia" | "ruby" | "elixir" => rest.trim().is_empty(),
        "erlang" => name.starts_with(char::is_uppercase) && (rest.trim().is_empty() || rest.trim_end().ends_with("->") || rest.trim_end().ends_with(',')),
        // a written type, `final`, `def`
        "dart" | "groovy" | "solidity" => rest.ends_with(char::is_whitespace) && !rest.trim().is_empty() && !rest.contains(['=', ';']) || rest.rsplit(['{', ';']).next().is_some_and(|r| rest.ends_with(char::is_whitespace) && !r.trim().is_empty() && !r.contains('=')),
        _ => false,
    };
    declared.then(|| if matches!(language, "php" | "perl") { format!("${name}") } else { name.to_owned() })
}

/// The initializer is only the name of the function: what follows it ends the binding.
fn ends(language: &str, after: &str) -> bool {
    let mut rest = after;
    match language {
        "elixir" | "erlang" => {
            if let Some(arity) = rest.strip_prefix('/') {
                rest = arity.trim_start_matches(|c: char| c.is_ascii_digit());
            }
        }
        "php" => rest = rest.strip_prefix("(...)").unwrap_or(rest),
        "scala" => rest = rest.strip_prefix(" _").unwrap_or(rest),
        _ => {}
    }
    let rest = rest.trim_start_matches([' ', '\t']);
    match language {
        "clojure" => return rest.starts_with(']'),
        "ocaml" => return rest.trim_start().strip_prefix("in").is_some_and(|r| r.starts_with(char::is_whitespace)),
        "erlang" => return rest.starts_with(','),
        "php" | "dart" | "zig" | "objc" | "solidity" | "perl" => return rest.starts_with(';'),
        _ => {}
    }
    if rest.starts_with([';', '}']) {
        return true;
    }
    let line = rest.split('\n').next().unwrap_or("");
    let comment = if matches!(language, "ruby" | "julia" | "elixir") { "#" } else { "//" };
    if !(line.trim().is_empty() || line.starts_with(comment)) {
        return false;
    }
    // the next line does not go on with the expression
    let next = rest[line.len()..].trim_start();
    next.starts_with(|c: char| c.is_alphanumeric() || matches!(c, '_' | '$' | '}' | '@' | '"')) || next.starts_with(comment)
}

/// Every step from the binding to the call stays in the block of the binding.
fn same_block(language: &str, indent: usize, between: &str) -> bool {
    let between = if language == "clojure" { between.trim_start().strip_prefix(']').unwrap_or(between) } else { between };
    let mut depth = 0i32;
    for c in between.chars() {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            _ => {}
        }
        if depth < 0 {
            return false;
        }
    }
    !matches!(language, "julia" | "ruby" | "elixir") || between.lines().skip(1).all(|l| l.trim().is_empty() || l.len() - l.trim_start().len() >= indent)
}

/// After the function values became references.
pub(crate) fn resolve(graph: &mut CodeGraph, within: impl Fn(&str) -> bool) {
    struct Reference {
        caller: NodeId,
        target: NodeId,
        language: String,
        start: usize,
        end: usize,
        lines: (usize, usize),
    }
    let mut by_file: BTreeMap<String, Vec<Reference>> = BTreeMap::new();
    for (_, e) in graph.iter_edges().filter(|(_, e)| e.edge_type == EdgeType::References && e.properties.get_string("reference_kind") == Some("function_value")) {
        let Ok(node) = graph.get_node(e.source_id) else { continue };
        let p = &node.properties;
        // a variable outside a function may be changed by any other
        let (Some(language), Some(path), NodeType::Function) = (p.get_string("language").filter(|l| LANGUAGES.contains(l) && within(l)), p.get_string("path"), node.node_type) else { continue };
        let (Some(start), Some(end), Some(first), Some(last)) = (e.properties.get_int("start_byte"), e.properties.get_int("end_byte"), p.get_int("line_start"), p.get_int("line_end")) else { continue };
        by_file.entry(path.to_owned()).or_default().push(Reference {
            caller: e.source_id, target: e.target_id, language: language.to_owned(), start: start as usize, end: end as usize, lines: (first.max(1) as usize, last.max(1) as usize),
        });
    }
    if by_file.is_empty() {
        return;
    }
    let mut owners: HashMap<&str, Vec<NodeId>> = HashMap::new();
    for (id, n) in graph.iter_nodes() {
        if let Some((path, _)) = n.properties.get_string("path").and_then(|p| by_file.get_key_value(p)) {
            if n.properties.get_string("unresolved_call_sites").is_some_and(|s| s.len() > 2) {
                owners.entry(path).or_default().push(id);
            }
        }
    }
    let mut calls: Vec<(NodeId, NodeId, Value, bool)> = Vec::new();
    for (path, references) in &by_file {
        let Some(source) = std::fs::read(path).ok().and_then(|b| String::from_utf8(b).ok()) else { continue };
        let starts: Vec<usize> = std::iter::once(0).chain(source.match_indices('\n').map(|(i, _)| i + 1)).collect();
        let sites: Vec<(NodeId, Value)> = owners.get(path.as_str()).into_iter().flatten()
            .flat_map(|id| graph.get_node(*id).map(|n| open_sites(&n.properties)).unwrap_or_default().into_iter().map(|s| (*id, s))).collect();
        for r in references {
            let line = starts.partition_point(|s| *s <= r.start) - 1;
            let (Some(before), Some(after)) = (source.get(starts[line]..r.start), source.get(r.end..)) else { continue };
            let Some(name) = bound_name(&r.language, before).filter(|_| ends(&r.language, after)) else { continue };
            let from = starts.get(r.lines.0 - 1).copied().unwrap_or(0);
            let to = starts.get(r.lines.1).copied().unwrap_or(source.len());
            if r.start < from || r.end > to || matches!(r.language.as_str(), "php") && ["compact(", "extract(", "$$"].iter().any(|w| source[from..to].contains(w)) {
                continue;
            }
            let indent = before.len() - before.trim_start().len();
            // the binding is the last mention before the value
            let mentions: Vec<usize> = source[from..to].match_indices(&name).map(|(i, _)| from + i)
                .filter(|i| !source[i + name.len()..].starts_with(|c| word(&r.language, c)) && !source[..*i].ends_with(|c| word(&r.language, c) || c == '$')).collect();
            let (earlier, later): (Vec<usize>, Vec<usize>) = mentions.into_iter().partition(|i| *i < r.start);
            if earlier.len() != 1 || earlier[0] < starts[line] || later.is_empty() {
                continue;
            }
            let mut found = Vec::new();
            for at in later {
                let next = &source[at + name.len()..];
                let site = sites.iter().find(|(_, s)| s["startByte"].as_u64().is_some_and(|b| b as usize == at || r.language == "clojure" && b as usize + 1 == at && source[..at].ends_with('(') || r.language == "ruby" && (at..=at + name.len() + 1).contains(&(b as usize))));
                let called = match r.language.as_str() {
                    "ruby" => next.starts_with(".call(") || next.starts_with(".("),
                    "elixir" => next.starts_with(".("),
                    "perl" => next.starts_with("->("),
                    "erlang" => next.starts_with('('),
                    // OCaml lists a mention among the sites too, with a kind of its own: `List.map f l` passes f on, it calls nothing
                    "ocaml" | "clojure" => site.is_some_and(|(_, s)| s["kind"].as_str() != Some("reference") && !s["callSiteId"].as_str().is_some_and(|id| id.ends_with(super::function_values::SUFFIX))),
                    _ => site.is_some() && next.starts_with('('),
                };
                if !called || !same_block(&r.language, indent, &source[r.end..at]) {
                    found.clear();
                    break;
                }
                let at_line = starts.partition_point(|s| *s <= at) - 1;
                found.push(match site {
                    Some((owner, site)) => (*owner, r.target, site.clone(), true),
                    None => (r.caller, r.target, json!({"callSiteId": format!("{path}:{}:{at}", at_line + 1), "callee": name, "rawCallee": name, "kind": "call",
                        "line": at_line + 1, "column": at - starts[at_line], "startByte": at, "endByte": at + name.len()}), false),
                });
            }
            calls.extend(found);
        }
    }
    let mut given: BTreeMap<NodeId, Vec<Value>> = BTreeMap::new();
    for (caller, target, site, open) in calls {
        let mut props = PropertyMap::new()
            .with("resolver", RESOLVER).with("resolved_by", RESOLVER.trim_end_matches("_v1")).with("resolver_evidence_version", 1i64)
            .with("resolution_status", "resolved_static").with("is_direct", "false")
            .with("call_site_id", site["callSiteId"].as_str().unwrap_or("").to_owned())
            .with("call_site_callee", site["callee"].as_str().unwrap_or("").to_owned())
            .with("call_site_kind", site["kind"].as_str().unwrap_or("call").to_owned());
        for (from, to) in [("line", "call_site_line"), ("column", "call_site_column"), ("startByte", "call_site_start_byte"), ("endByte", "call_site_end_byte")] {
            if let Some(value) = site[from].as_i64() {
                props = props.with(to, value);
            }
        }
        let _ = graph.add_edge(caller, target, EdgeType::Calls, props);
        if open {
            given.entry(caller).or_default().push(site);
        }
    }
    for (caller, sites) in given {
        let Ok(node) = graph.get_node(caller) else { continue };
        let props = node.properties.clone();
        let mut open = open_sites(&props);
        open.retain(|s| !sites.contains(s));
        write_open(graph, caller, props.with(HELD, serde_json::to_string(&sites).unwrap_or_default()), open);
    }
}
