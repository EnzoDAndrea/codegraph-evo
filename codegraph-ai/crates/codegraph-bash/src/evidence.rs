// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
// Bash AST evidence without shared IR changes.
use codegraph::{CodeGraph, EdgeType, NodeId, PropertyMap};
use codegraph_parser_api::{CodeIR, ParserError};
use std::path::Path;
use tree_sitter::Node;
#[derive(Default)]
pub(crate) struct Evidence {
    pub functions: Vec<Declaration>,
    pub calls: Vec<Site>,
    pub binding_mutation: bool,
    /// the commands that may change the bindings, in source order.
    pub events: Vec<Event>,
}

/// `source`/`.`, `eval`, `enable`, `alias`, `unset`.
#[derive(Default, Clone)]
pub(crate) struct Event {
    pub start: usize,
    /// 1-based line and column
    pub line: usize,
    pub column: usize,
    /// in a function body: it may run at every call
    pub floating: bool,
    pub around: Around,
    /// `eval`, `enable`, or arguments with expansions: any binding may change
    pub dynamic: bool,
    /// the names a literal `alias n=…` / `unset n` touches
    pub names: Vec<String>,
    pub source: bool,
    pub alias: bool,
    /// the literal path of `source`/`.`
    pub path: Option<String>,
}

/// Kept on the way down the tree (`parent` of a node walks down from the root: asked for each command of a deep script it
/// costs the cube of the depth).
#[derive(Default, Clone)]
pub(crate) struct Around {
    /// the script-level loops (`while`/`until`, `for`, `select`, C-style `for`); none in a function.
    pub loops: Vec<(usize, usize)>,
    /// the innermost part that runs in a process of its own (`( … )`, `$( … )`, `<( … )`, a member of a
    /// pipe, a command with `&`): 1-based line and column of its start and of its end.
    pub process: Option<(usize, usize, usize, usize)>,
}

impl Around {
    /// The context of `child`, the `at`-th of `siblings` (the children of `parent`).
    pub fn child(&self, parent: Node<'_>, siblings: &[Node<'_>], at: usize, in_function: bool) -> Self {
        let child = siblings[at];
        let mut out = self.clone();
        if !in_function && matches!(child.kind(), "while_statement" | "for_statement" | "c_style_for_statement") {
            out.loops.push((child.start_byte(), child.end_byte()));
        }
        let own = matches!(child.kind(), "subshell" | "command_substitution" | "process_substitution")
            || (parent.kind() == "pipeline" && child.is_named())
            || (child.is_named() && siblings.get(at + 1).is_some_and(|n| n.kind() == "&"));
        if own {
            let (from, to) = (child.start_position(), child.end_position());
            out.process = Some((from.row + 1, from.column + 1, to.row + 1, to.column + 1));
        }
        out
    }
}
pub(crate) struct Declaration {
    pub start: usize,
    pub end: usize,
    pub top_level: bool,
    pub parent: Option<usize>,
    pub script: bool,
}
pub(crate) struct Site {
    caller: usize,
    callee: String,
    literal: bool,
    start: usize,
    loops: Vec<(usize, usize)>,
    line: usize,
    column: usize,
    end_line: usize,
    end_column: usize,
    /// the function is named, not run
    value: bool,
}
pub(crate) fn command_name(node: Node<'_>, source: &[u8]) -> String {
    let name = if node.kind() == "command" {
        node.child_by_field_name("name")
    } else {
        node.child(0)
    };
    let text = name.and_then(|n| n.utf8_text(source).ok()).unwrap_or_default();
    // a leading backslash only suppresses alias expansion (`\.`, `\source`, `\f`): quote
    // removal gives the command itself
    match text.strip_prefix('\\') {
        Some(rest) if !rest.is_empty() && !rest.starts_with(['\\', '$', '`', '"', '\'']) && !rest.contains('\\') => rest.to_owned(),
        _ => text.to_owned(),
    }
}
/// the literal name given to the variable `"$f"` by the statement right before the command.
fn held_command(command: Node<'_>, name: &str, source: &[u8]) -> Option<String> {
    let variable = name.trim_matches('"').strip_prefix('$')?;
    let variable = variable.strip_prefix('{').and_then(|v| v.strip_suffix('}')).unwrap_or(variable);
    let before = command.prev_named_sibling().filter(|b| b.kind() == "variable_assignment")?;
    // `f=x "$f"` (one command) is read before the assignment
    let between = source.get(before.end_byte()..command.start_byte())?;
    if command.child_by_field_name("name").is_none_or(|n| n.start_byte() != command.start_byte()) || !between.iter().any(|b| matches!(b, b'\n' | b';')) || between.contains(&b'#') {
        return None;
    }
    let (assigned, value) = before.utf8_text(source).ok()?.split_once('=')?;
    let value = value.trim_matches(['"', '\'']);
    let word = value.starts_with(|c: char| c.is_alphabetic() || c == '_') && value.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '-'));
    (assigned == variable && word).then(|| value.to_owned())
}

impl Site {
    pub fn from_node(node: Node<'_>, source: &[u8], caller: usize, loops: &[(usize, usize)]) -> Self {
        let name = node.child_by_field_name("name");
        let callee = command_name(node, source);
        let literal = name.is_some_and(|n| {
            n.kind() == "word"
                || (n.kind() == "command_name"
                    && n.named_child_count() == 1
                    && n.named_child(0).is_some_and(|c| c.kind() == "word"))
        });
        // `f=own; "$f"`: the command just assigned
        let (callee, literal) = match held_command(node, &callee, source).filter(|_| !literal) {
            Some(command) => (command, true),
            None => (callee, literal),
        };
        Self {
            caller,
            callee,
            literal,
            start: node.start_byte(),
            loops: loops.to_vec(),
            line: node.start_position().row + 1,
            column: node.start_position().column + 1,
            end_line: node.end_position().row + 1,
            end_column: node.end_position().column + 1,
            value: false,
        }
    }

    /// the function a command is given by name.
    pub fn named(node: Node<'_>, name: String, caller: usize, loops: &[(usize, usize)]) -> Self {
        Self { callee: name, literal: true, value: true, ..Self::from_node(node, &[], caller, loops) }
    }
}
/// `resolver` of the Calls the order of the script proves.
pub(crate) const SOURCE_ORDER_RESOLVER: &str = "bash_source_order_v1";

/// what a file can do to the bindings of a script that sources it: the names of its
/// literal `alias`/`unset`, whether it has `eval`/`enable`/expanded arguments, and the literal paths it sources (null:
/// dynamic). Function names are its Function nodes.
pub(crate) fn binding_events(evidence: &Evidence) -> Option<String> {
    if evidence.events.is_empty() {
        return None;
    }
    let mut names: Vec<&String> = evidence.events.iter().filter(|e| !e.source).flat_map(|e| &e.names).collect();
    names.sort();
    names.dedup();
    let sources: Vec<&Option<String>> = evidence.events.iter().filter(|e| e.source).map(|e| &e.path).collect();
    // where each `source` stands, whether it is in a function body and the process it runs in, when not the script's
    let positions: Vec<serde_json::Value> = evidence.events.iter().filter(|e| e.source).map(|e| serde_json::json!([e.line, e.column, e.floating, e.around.process.map(|(l, c, m, d)| [l, c, m, d])])).collect();
    Some(serde_json::json!({"dynamic": evidence.events.iter().any(|e| e.dynamic), "names": names, "sources": sources, "positions": positions}).to_string())
}

/// a `source` argument relative to the directory of the script itself (`$(dirname "$0")/x`,
/// `${BASH_SOURCE%/*}/x`): the literal path `./x`.
pub(crate) fn script_relative(text: &str) -> Option<String> {
    let plain: String = text.chars().filter(|c| *c != '"').collect();
    let rest = ["$(dirname $0)/", "$(dirname ${0})/", "$(dirname $BASH_SOURCE)/", "$(dirname ${BASH_SOURCE})/", "$(dirname ${BASH_SOURCE[0]})/",
        "${BASH_SOURCE%/*}/", "${BASH_SOURCE[0]%/*}/", "${0%/*}/"].iter().find_map(|p| plain.strip_prefix(p))?;
    relative(rest)
}

fn relative(rest: &str) -> Option<String> {
    let literal = !rest.is_empty() && rest.chars().all(|c| c.is_alphanumeric() || matches!(c, '/' | '.' | '_' | '-'));
    literal.then(|| format!("./{rest}"))
}

/// `$DIR/x` or `${DIR}/x` with `DIR` given once in the script, to the directory of the script
/// (`DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"`, `DIR=$(dirname "$0")`), possibly followed by `/..`.
pub(crate) fn variable_relative(text: &str, source: &str) -> Option<String> {
    let plain: String = text.chars().filter(|c| *c != '"').collect();
    let (name, rest) = plain.strip_prefix('$')?.split_once('/')?;
    let name = name.strip_prefix('{').and_then(|n| n.strip_suffix('}')).unwrap_or(name);
    if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return None;
    }
    // any other word that is the name (`read DIR`, `unset DIR`, `for DIR in`, `DIR+=`) may change it
    let mut value = None;
    let mut from = 0;
    while let Some(i) = source[from..].find(name).map(|i| i + from) {
        let end = i + name.len();
        from = end;
        let before = source[..i].chars().next_back();
        let after = source[end..].chars().next();
        let word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
        if word(before) || word(after) || matches!(before, Some('$' | '{')) {
            continue;
        }
        if after != Some('=') || value.is_some() {
            return None;
        }
        value = source[end + 1..].lines().next();
    }
    let value: String = value?.chars().filter(|c| *c != '"').collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ").replace(" -- ", " ").replace("&>/dev/null ", "").replace(">/dev/null 2>&1 ", "").replace("> /dev/null ", "").replace(">/dev/null ", "").replace(" -P", "");
    let directory = |t: &str| ["$(dirname $0)", "$(dirname ${0})", "$(dirname $BASH_SOURCE)", "$(dirname ${BASH_SOURCE})", "$(dirname ${BASH_SOURCE[0]})", "${BASH_SOURCE%/*}", "${BASH_SOURCE[0]%/*}", "${0%/*}"]
        .iter().find_map(|p| t.strip_prefix(p).map(str::to_owned));
    let up = match value.strip_prefix("$(cd ").and_then(|v| v.strip_suffix("&& pwd)").or_else(|| v.strip_suffix("; pwd)"))) {
        Some(inner) => directory(inner.trim())?,
        None => directory(&value)?,
    };
    if !(up.is_empty() || up.split('/').skip(1).all(|p| p == "..") && up.starts_with('/')) {
        return None;
    }
    relative(&format!("{}{rest}", up.trim_start_matches('/').split('/').filter(|p| !p.is_empty()).map(|p| format!("{p}/")).collect::<String>()))
}

fn resolve(ir: &CodeIR, evidence: &Evidence, site: &Site) -> Result<usize, &'static str> {
    if evidence.binding_mutation {
        return Err("binding_mutation_unproven");
    }
    if !site.literal {
        return Err("dynamic_command_name");
    }
    let matches: Vec<_> = ir
        .functions
        .iter()
        .zip(&evidence.functions)
        .enumerate()
        .filter(|(_, (f, d))| !d.script && f.name == site.callee)
        .collect();
    if matches.len() > 1 {
        return Err("ambiguous_declaration");
    }
    let Some((index, (_, declaration))) = matches.first() else {
        return Err("external_or_builtin_command");
    };
    if !declaration.top_level {
        return Err("conditional_or_nested_binding");
    }
    if evidence.functions[site.caller].script && declaration.start >= site.start {
        return Err("declaration_not_visible");
    }
    Ok(*index)
}
/// for a site the bindings may change, the one top-level declaration the order of the
/// script proves (it runs before the site and nothing of the file can rebind its name after it), with the `source`
/// commands the server must still verify (`between`: it may run between the declaration and the site).
fn source_order(ir: &CodeIR, evidence: &Evidence, site: &Site) -> Option<(usize, serde_json::Value)> {
    if !site.literal || evidence.events.iter().any(|e| e.dynamic) {
        return None;
    }
    let matches: Vec<usize> = ir
        .functions
        .iter()
        .zip(&evidence.functions)
        .enumerate()
        .filter(|(_, (f, d))| !d.script && f.name == site.callee)
        .map(|(i, _)| i)
        .collect();
    let [index] = matches[..] else { return None };
    let declaration = &evidence.functions[index];
    if !declaration.top_level {
        return None;
    }
    let caller = &evidence.functions[site.caller];
    let script = caller.script;
    if script {
        if declaration.end > site.start {
            return None;
        }
    } else if !caller.top_level || declaration.end > caller.start {
        return None;
    }
    let shares_loop = |e: &Event| e.around.loops.iter().any(|l| site.loops.contains(l));
    // may run after the declaration and before (or while) the site runs
    let between = |e: &Event| e.floating || (e.start >= declaration.end && (!script || e.start < site.start || shares_loop(e)));
    let mut sources = Vec::new();
    for e in &evidence.events {
        let touches = e.names.iter().any(|n| *n == site.callee);
        if e.source {
            // a script-level `source` read after a script site (and not in a loop with it) runs after it
            if script && !e.floating && e.start > site.start && !shares_loop(e) {
                continue;
            }
            sources.push(serde_json::json!({"path": e.path, "between": between(e)}));
        } else if touches && (e.alias || between(e) || e.floating || e.start >= declaration.end) {
            // `alias n` shadows the function for the commands read after it; `unset n` after the declaration
            return None;
        }
    }
    Some((index, serde_json::json!({"target": declaration.start, "sources": sources})))
}

pub(crate) fn map_calls(
    ir: &CodeIR,
    evidence: &Evidence,
    graph: &mut CodeGraph,
    path: &Path,
    ids: &[NodeId],
) -> Result<(), ParserError> {
    if evidence.functions.len() != ir.functions.len()
        || ids.len() != ir.functions.len()
        || evidence.calls.iter().any(|s| s.caller >= ids.len())
    {
        return Err(ParserError::GraphError(
            "Invalid Bash AST evidence".to_owned(),
        ));
    }
    let mut unresolved = vec![Vec::new(); ids.len()];
    let mut values = vec![Vec::new(); ids.len()];
    for site in &evidence.calls {
        let id = format!(
            "{}:{}:{}:{}:{}{}",
            path.display(),
            site.line,
            site.column,
            site.end_line,
            site.end_column,
            if site.value { ":value" } else { "" }
        );
        // the order of the script proves the declaration; without `source` commands
        // nothing else can rebind it (edge here), else the server verifies the sourced files
        let mut order = None;
        let outcome = match resolve(ir, evidence, site) {
            Err("binding_mutation_unproven") => match source_order(ir, evidence, site) {
                Some((index, candidate)) if candidate["sources"].as_array().is_some_and(|s| s.is_empty()) => Ok((index, SOURCE_ORDER_RESOLVER)),
                Some((_, candidate)) => {
                    order = Some(candidate);
                    Err("binding_mutation_unproven")
                }
                None => Err("binding_mutation_unproven"),
            },
            other => other.map(|index| (index, "bash_local_v1")),
        };
        match outcome {
   Ok((index, resolver)) if site.value => {
    let props=PropertyMap::new().with("reference_kind","function_value").with("resolver",resolver).with("resolved_by",resolver)
     .with("resolution_status","resolved_static").with("reference_site_id",id).with("binding",site.callee.clone())
     .with("line",site.line as i64).with("column",site.column as i64);
    graph.add_edge(ids[site.caller],ids[index],EdgeType::References,props).map_err(|e|ParserError::GraphError(e.to_string()))?;
   }
   Ok((index, resolver))=>{
    let props=PropertyMap::new().with("resolver",resolver).with("resolved_by",resolver)
     .with("resolver_evidence_version",1i64).with("resolution_status","resolved_static").with("is_direct",true)
     .with("binding",site.callee.clone()).with("call_site_id",id).with("call_site_line",site.line as i64)
     .with("call_site_column",site.column as i64).with("call_site_end_line",site.end_line as i64).with("call_site_end_column",site.end_column as i64);
    graph.add_edge(ids[site.caller],ids[index],EdgeType::Calls,props).map_err(|e|ParserError::GraphError(e.to_string()))?;
   }
   Err(reason)=>{
    let mut value = serde_json::json!({"callee":site.callee,"callerName":ir.functions[site.caller].name,"line":site.line,"column":site.column,"endLine":site.end_line,"endColumn":site.end_column,"callSiteId":id,"isDirect":site.literal,"reason":reason});
    if let Some(candidate) = order {
     value["sourceOrder"] = candidate;
    }
    if site.value { values[site.caller].push(value) } else { unresolved[site.caller].push(value) }
   }
  }
    }
    for (index, sites) in unresolved.into_iter().enumerate() {
        let node = graph
            .get_node(ids[index])
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
        let names: Vec<String> = sites
            .iter()
            .filter_map(|s| s["callee"].as_str().map(str::to_owned))
            .collect();
        let declaration = &evidence.functions[index];
        let mut props = node
            .properties
            .clone()
            .with("language", "bash")
            .with("declaration_start_byte", declaration.start as i64)
            .with("bash_top_level", declaration.top_level)
            .with("declaration_end_byte", declaration.end as i64)
            .with("unresolved_count", sites.len() as i64)
            .with("unresolved_calls", names)
            .with(
                "unresolved_call_sites",
                serde_json::to_string(&sites)
                    .map_err(|e| ParserError::GraphError(e.to_string()))?,
            );
        if !values[index].is_empty() {
            props = props.with("function_value_sites", serde_json::to_string(&values[index]).map_err(|e| ParserError::GraphError(e.to_string()))?);
        }
        if declaration.script {
            props = props
                .with("is_synthetic", true)
                .with("execution_scope_kind", "script");
        }
        graph
            .update_node_properties(ids[index], props)
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
    }
    Ok(())
}
