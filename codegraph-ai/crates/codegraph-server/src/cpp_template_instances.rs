// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! the calls written in templates, read for each use of the repository.
//!
//! `template <class T> void store(T& x) { x.save(); }` calls `Item::save` when the repository calls `store(item)`. Starting from the functions
//! that are no templates, each call that chooses a template with types all known gives an instance: the template with what its parameters
//! stand for. Its body is read with them ([`super::expressions::Reader`]), and so are the templates it calls in turn. What a call of the body
//! chooses in the instances are the functions it reaches; where an instance does not say, the call stays among the open ones too.

use super::expressions::{Picked, Reader};
use super::instances::{self, Arg, Env, Scope, Types, View};
use super::*;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

pub(super) const INSTANCE_CALL: &str = "cpp_instance_call_v1";
/// the instances of one template, the templates in one another, the instances of all
const PER_TEMPLATE: usize = 48;
const NESTED: usize = 24;
const ALL: usize = 60_000;
const LONGEST: usize = 600;

/// What the pass reads of the pass over the calls it follows.
pub(super) struct Context<'a> {
    pub members: &'a Members,
    pub directives: &'a DirectiveIndex,
    pub owners: &'a HashMap<NodeId, NodeId>,
    pub inclass: &'a HashMap<NodeId, NodeId>,
}

/// A function read with its parameters bound.
#[derive(Clone)]
struct Frame {
    id: NodeId,
    class: Option<NodeId>,
    scope: Scope,
    depth: usize,
    /// the files of the translation unit it comes from; None for a function that is no template
    unit: Option<Rc<HashSet<String>>>,
}

/// What the instances say of a call of a template.
#[derive(Default)]
struct Answer {
    targets: BTreeSet<NodeId>,
    open: bool,
}

struct Body {
    path: String,
    begin: i64,
    cv: ObjectCv,
    /// the class it is a member of, and the scope it is written in
    class: Option<NodeId>,
    start: String,
    /// it is a template, or a member of one: what its calls reach depends on the instance
    template: bool,
    sites: Vec<Value>,
}

/// The calls of the function `id`: the ones the crate left open and the ones it bound in a template.
fn body(graph: &CodeGraph, context: &Context, of_edges: &HashMap<NodeId, Vec<Value>>, id: NodeId) -> Option<Body> {
    let p = &graph.get_node(id).ok()?.properties;
    let path = p.get_string("path")?.to_owned();
    let raw = p.get_string(CROSS_FILE_ORIGINAL).and_then(|raw| serde_json::from_str::<Value>(raw).ok()).and_then(|v| v["sites"].as_str().map(str::to_owned))
        .or_else(|| p.get_string("unresolved_call_sites").map(str::to_owned)).unwrap_or_default();
    let mut sites: Vec<Value> = serde_json::from_str(&raw).unwrap_or_default();
    sites.extend(of_edges.get(&id).into_iter().flatten().cloned());
    let class = context.owners.get(&id).or_else(|| context.inclass.get(&id)).copied();
    let name = plain_name(p.get_string("name").unwrap_or(""));
    let start = class.and_then(|c| graph.get_node(c).ok()).and_then(|n| n.properties.get_string("name").map(plain_name)).unwrap_or_else(|| target_namespace(&name).to_owned());
    let of_template = |class: NodeId| context.members.index.classes.get(&class).is_some_and(|c| !c.params.is_empty() || c.raw.contains('<'))
        || context.members.index.within_template(class);
    let template = p.contains_key("cpp_template_signature") || !p.get_string_list_compat("cpp_template_parameters").unwrap_or_default().is_empty()
        || p.get_string("cpp_parameter_signature").is_some_and(|s| has_auto(s)) || class.is_some_and(of_template);
    Some(Body { path, begin: p.get_int("line_start").unwrap_or(0), cv: ObjectCv::caller(p), class, start, template, sites })
}

/// A parameter `auto` in the list of parameters.
pub(super) fn has_auto(signature: &str) -> bool {
    signature.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).any(|w| w == "auto")
}

fn known(t: &str) -> bool {
    !t.contains(['?', '\'']) && !t.is_empty() && t.len() < LONGEST && !t.contains("callable") && !t.contains("memptr")
}

/// The instance a chosen function is: its definition with what its parameters stand for. Err: a parameter is not known.
fn frame(reader: &Reader, context: &Context, picked: &Picked, id: NodeId, depth: usize, unit: &Rc<HashSet<String>>) -> Result<Option<Frame>, ()> {
    let graph = reader.types.graph;
    let index = &context.members.index;
    let Ok(node) = graph.get_node(id) else { return Ok(None) };
    if node.node_type != NodeType::Function {
        return Ok(None);
    }
    let c = &picked.candidate;
    let mut env: Env = Vec::new();
    // the parameters the arguments do not give: their defaults
    for p in &c.template {
        let arg = match instances::lookup(&picked.env, &p.name) {
            Some(arg) if !matches!(arg, Arg::Unknown) => arg.clone(),
            _ if p.pack => Arg::Pack(Vec::new()),
            // (`template <class T, enable_if_t<…, int> = 0>`: nothing in the body names it)
            _ if p.name.is_empty() || p.name == "enable_if" => continue,
            _ if p.default.is_empty() => return Err(()),
            _ => {
                let mut scope = c.scope.clone();
                scope.env.extend(env.iter().cloned());
                match reader.types.arguments(&p.default, &scope, 0).into_iter().next().filter(|t| t != "?") {
                    Some(t) => Arg::One(t),
                    None => return Err(()),
                }
            }
        };
        env.push((p.name.clone(), arg));
    }
    let class = (c.member || c.scope.path.contains('<')).then(|| reader.types.instance(&c.scope.path)).flatten();
    if env.is_empty() && !c.scope.path.contains('<') {
        return Ok(None);
    }
    // the names the definition gives to the parameters, when it is written apart from the declaration
    if id != c.id {
        let own = instances::parameters(node.properties.get_string_list_compat("cpp_template_parameters"));
        let of_class: Vec<(String, Arg)> = class.as_ref().map(|i| i.env.clone()).unwrap_or_default();
        let given: Vec<(String, Arg)> = of_class.into_iter().chain(env.iter().cloned()).collect();
        let given = if own.len() == env.len() { env.clone() } else { given };
        if own.len() == given.len() {
            for (p, (name, arg)) in own.iter().zip(&given) {
                if p.name != *name && !p.name.is_empty() {
                    env.push((p.name.clone(), arg.clone()));
                }
            }
        } else if !own.is_empty() {
            return Err(());
        }
    }
    let all = |arg: &Arg| match arg { Arg::One(t) => known(t), Arg::Pack(all) => all.iter().all(|t| known(t)), Arg::Unknown => false };
    if !env.iter().all(|(_, arg)| all(arg)) || !known(&format!("{}:", c.scope.path)) {
        return Err(());
    }
    let class = class.map(|i| i.class).filter(|class| index.classes.contains_key(class));
    Ok(Some(Frame { id, class, scope: Scope { path: c.scope.path.clone(), env }, depth, unit: Some(unit.clone()) }))
}

fn key(f: &Frame) -> String {
    let shown = |arg: &Arg| match arg { Arg::One(t) => t.clone(), Arg::Pack(all) => format!("[{}]", all.join(",")), Arg::Unknown => "?".to_owned() };
    format!("{}|{}|{}", f.id, f.scope.path, f.scope.env.iter().map(|(n, a)| format!("{n}={}", shown(a))).collect::<Vec<_>>().join(";"))
}

/// The class whose members the body of `TEST_F(Fixture, Name) { … }` or `TEST_CASE_METHOD(Fixture, "title") { … }` sees.
fn fixture_class(graph: &CodeGraph, context: &Context, sees: &HashSet<String>, body: &Body, id: NodeId) -> Option<NodeId> {
    let (macro_name, rest) = graph.get_node(id).ok()?.properties.get_string("signature")?.trim().split_once('(')?;
    if !FIXTURES.contains(&macro_name.trim()) {
        return None;
    }
    let view = View { visible: sees, path: &body.path, lines: (body.begin, i64::MAX), directives: context.directives };
    let types = Types { members: context.members, graph, view };
    let scope = Scope { path: if body.start.is_empty() { String::new() } else { format!("::{}", body.start) }, env: Vec::new() };
    let t = types.canonical(rest.split([',', ')']).next()?.trim(), &scope, 0)?;
    types.instance(&t).map(|i| i.class)
}

/// The macros whose first argument is the class the test is a member of.
pub(super) const FIXTURES: [&str; 7] = ["TEST_F", "TEST_P", "TYPED_TEST", "TYPED_TEST_P", "TEST_CASE_METHOD", "TEST_CASE_FIXTURE", "SCENARIO_METHOD"];

/// a test written once for several types: the name the body gives to the type, and the types as written.
/// (`TYPED_TEST(Suite, Name)`: the types are those of the suite)
fn typed_test(signature: &str) -> Option<(&'static str, Vec<String>, Option<String>)> {
    let (name, rest) = signature.trim().split_once('(')?;
    let args = instances::split_top(rest.trim_end().strip_suffix(')').unwrap_or(rest), ',');
    match name.trim() {
        "TYPED_TEST" | "TYPED_TEST_P" => Some(("TypeParam", Vec::new(), Some(args.first()?.clone()))),
        "TEMPLATE_TEST_CASE" | "TEMPLATE_TEST_CASE_METHOD" => {
            let types = args.into_iter().skip_while(|a| !a.starts_with('"')).skip_while(|a| a.starts_with('"')).collect();
            Some(("TestType", types, None))
        }
        // (doctest: the name of the type is written too)
        "TEST_CASE_TEMPLATE" if args.get(1).map(String::as_str) == Some("T") => Some(("T", args[2..].to_vec(), None)),
        _ => None,
    }
}

/// The instances of the typed test `id`: one for each type of its suite.
fn typed_frames(graph: &CodeGraph, context: &Context, units: &mut TranslationUnits, suites: &HashMap<String, Vec<(String, String)>>, id: NodeId, body: &Body) -> Vec<Frame> {
    let Some((name, own, suite)) = graph.get_node(id).ok().and_then(|n| n.properties.get_string("signature").and_then(typed_test)) else { return Vec::new() };
    let mut written: Vec<(String, String)> = own.into_iter().map(|t| (body.path.clone(), t)).collect();
    if let Some(suite) = &suite {
        written.extend(suites.get(suite.rsplit("::").next().unwrap_or(suite)).into_iter().flatten().map(|(path, types)| (path.clone(), types.clone())));
    }
    let mut frames = Vec::new();
    let mut seen = HashSet::new();
    for (path, types) in written {
        let sees = Rc::new(units.visible(&path).unwrap_or_else(|| units.closure(&path)));
        // (a header of tests is read by the source that names the types)
        if path != body.path && !sees.contains(&body.path) {
            continue;
        }
        let view = View { visible: &sees, path: &path, lines: (0, i64::MAX), directives: context.directives };
        let reading = Types { members: context.members, graph, view };
        let scope = Scope { path: if body.start.is_empty() { String::new() } else { format!("::{}", body.start) }, env: Vec::new() };
        let Some(found) = reading.canonical(&types, &scope, 0) else { continue };
        let all = match super::instances::library_parts(&found).filter(|(list, _)| suite.is_some() && list.rsplit("::").next() == Some("Types")) {
            Some((_, all)) => all,
            None => vec![found],
        };
        for t in all.into_iter().filter(|t| known(t)) {
            if !seen.insert(t.clone()) || frames.len() >= PER_TEMPLATE {
                continue;
            }
            let fixture = suite.as_ref().and_then(|s| reading.canonical(&format!("{s}<{t}>"), &scope, 0)).filter(|f| reading.instance(f).is_some());
            let mut env: Env = vec![(name.to_owned(), Arg::One(t))];
            if let Some(f) = &fixture {
                env.push(("TestFixture".to_owned(), Arg::One(f.clone())));
            }
            let class = fixture.as_ref().and_then(|f| reading.instance(f)).map(|i| i.class);
            frames.push(Frame { id, class, scope: Scope { path: fixture.unwrap_or_else(|| scope.path.clone()), env }, depth: 1, unit: Some(sees.clone()) });
        }
    }
    frames
}

/// The edges of the calls of templates, from their instances.
pub(super) fn resolve(graph: &mut CodeGraph, context: &Context, units: &mut TranslationUnits) {
    let members = context.members;
    // the names a call must have to reach a template
    let mut names: HashSet<String> = HashSet::new();
    let mut roots: Vec<NodeId> = Vec::new();
    let mut of_edges: HashMap<NodeId, Vec<(i64, i64, Value)>> = HashMap::new();
    for (id, n) in graph.iter_nodes().filter(|(_, n)| matches!(n.node_type, NodeType::Function | NodeType::Class) && n.properties.get_string("language") == Some("cpp")) {
        let p = &n.properties;
        let class = context.owners.get(&id).or_else(|| context.inclass.get(&id)).copied().or_else(|| members.owner_of.get(&id).copied());
        let of_template = |class: NodeId| members.index.classes.get(&class).is_some_and(|c| !c.params.is_empty() || c.raw.contains('<')) || members.index.within_template(class);
        let template = !p.get_string_list_compat("cpp_template_parameters").unwrap_or_default().is_empty() || p.get_string("cpp_parameter_signature").is_some_and(has_auto)
            || class.is_some_and(of_template) || n.node_type == NodeType::Class && of_template(id);
        if template {
            names.insert(plain_name(p.get_string("name").unwrap_or("")).rsplit("::").next().unwrap_or("").to_owned());
        } else if n.node_type == NodeType::Function {
            roots.push(id);
        }
    }
    if names.is_empty() {
        return;
    }
    for (_, e) in graph.iter_edges().filter(|(_, e)| e.edge_type == EdgeType::Calls) {
        if let Some(site) = e.properties.get_string("cpp_call").and_then(|raw| serde_json::from_str::<Value>(raw).ok()) {
            of_edges.entry(e.source_id).or_default().push((site["line"].as_i64().unwrap_or(0), site["column"].as_i64().unwrap_or(0), site));
        }
    }
    let mut suites: HashMap<String, Vec<(String, String)>> = HashMap::new();
    for (_, n) in graph.iter_nodes().filter(|(_, n)| n.node_type == NodeType::CodeFile) {
        let Some(path) = n.properties.get_string("path") else { continue };
        for (suite, types) in n.properties.get_string_list_compat("cpp_typed_suites").unwrap_or_default().iter().filter_map(|s| s.split_once('|')) {
            suites.entry(suite.rsplit("::").next().unwrap_or(suite).to_owned()).or_default().push((path.to_owned(), types.to_owned()));
        }
    }
    for all in suites.values_mut() {
        all.sort();
    }
    let of_edges: HashMap<NodeId, Vec<Value>> = of_edges.into_iter().map(|(id, mut all)| {
        all.sort_by(|a, b| (a.0, a.1, a.2["callee"].as_str()).cmp(&(b.0, b.1, b.2["callee"].as_str())));
        (id, all.into_iter().map(|(_, _, site)| site).collect())
    }).collect();
    roots.sort_unstable();
    let mut bodies: HashMap<NodeId, Option<Rc<Body>>> = HashMap::new();
    let mut visible: HashMap<String, Rc<HashSet<String>>> = HashMap::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut count: HashMap<NodeId, usize> = HashMap::new();
    let mut incomplete: HashSet<NodeId> = HashSet::new();
    let mut answers: BTreeMap<(NodeId, String), Answer> = BTreeMap::new();
    let mut work: std::collections::VecDeque<Frame> = roots.into_iter().map(|id| Frame { id, class: None, scope: Scope::default(), depth: 0, unit: None }).collect();
    let mut total = 0usize;
    members.index.forget();
    while let Some(f) = work.pop_front() {
        let root = f.depth == 0;
        // (a function that is no template is read once: its calls are not kept)
        let found = if root { body(graph, context, &of_edges, f.id).map(Rc::new) } else { bodies.entry(f.id).or_insert_with(|| body(graph, context, &of_edges, f.id).map(Rc::new)).clone() };
        let Some(body) = found else { continue };
        if root && body.template {
            continue;
        }
        if root {
            let typed = typed_frames(graph, context, units, &suites, f.id, &body);
            if !typed.is_empty() {
                for next in typed {
                    if seen.insert(key(&next)) {
                        total += 1;
                        work.push_back(next);
                    }
                }
                continue;
            }
        }
        let sees = f.unit.clone().unwrap_or_else(|| visible.entry(body.path.clone()).or_insert_with(|| Rc::new(units.visible(&body.path).unwrap_or_else(|| units.closure(&body.path)))).clone());
        let class = if root { body.class.or_else(|| fixture_class(graph, context, &sees, &body, f.id)) } else { f.class };
        for site in &body.sites {
            let callee = site["callee"].as_str().unwrap_or("");
            let leaf = called_name(callee);
            if root && !names.contains(leaf) {
                continue;
            }
            let ctx = receiver_expr::TypeContext {
                class, start: &body.start, visible: &sees, path: &body.path, line: site["line"].as_i64().unwrap_or(i64::MAX), begin: body.begin, cv: body.cv, directives: context.directives,
            };
            let view = View { visible: &sees, path: &body.path, lines: (body.begin, ctx.line), directives: context.directives };
            let types = Types { members, graph, view };
            let reader = if root { Reader::new(types, class, &body.start, body.cv, &ctx) } else {
                // (a member written out of its class, a function of a namespace)
                let path = if f.scope.path.is_empty() && !body.start.is_empty() { format!("::{}", body.start) } else { f.scope.path.clone() };
                Reader::of_instance(types, class, Scope { path, env: f.scope.env.clone() }, body.cv, &ctx)
            };
            let mut skip = false;
            let mut unsure = false;
            for branch in site["instance"]["constexpr"].as_array().into_iter().flatten().filter(|_| !root) {
                match reader.types.condition(branch[0].as_str().unwrap_or(""), &reader.scope, 0) {
                    Some(holds) => skip |= branch[1] != holds,
                    None => unsure = true,
                }
            }
            if skip {
                continue;
            }
            let answer = (!root).then(|| (f.id, site["callSiteId"].as_str().unwrap_or("").to_owned()));
            let found = if unsure { None } else { reader.site_targets(site, !root) };
            let Some((targets, picked)) = found.filter(|(all, _)| !all.is_empty()) else {
                if let Some(key) = answer {
                    answers.entry(key).or_default().open = true;
                }
                continue;
            };
            if let Some(key) = answer {
                answers.entry(key).or_default().targets.extend(targets.iter().copied());
            }
            let Some(picked) = picked else { continue };
            for target in targets {
                match frame(&reader, context, &picked, target, f.depth + 1, &sees) {
                    Ok(Some(next)) => {
                        let of = count.entry(target).or_insert(0);
                        if f.depth >= NESTED || *of >= PER_TEMPLATE || total >= ALL {
                            incomplete.insert(target);
                        } else if seen.insert(key(&next)) {
                            *of += 1;
                            total += 1;
                            work.push_back(next);
                        }
                    }
                    Ok(None) => {}
                    Err(()) => { incomplete.insert(target); }
                }
            }
        }
    }
    members.index.forget();
    apply(graph, &answers, &incomplete);
}

/// `m` of `x.template m<A>`, `f` of `n::f<A>`.
pub(super) fn called_name(callee: &str) -> &str {
    let mut depth = 0i32;
    let mut end = callee.len();
    for (i, c) in callee.char_indices().rev() {
        match c {
            '>' if !callee[..i].ends_with('-') => { depth += 1; }
            '<' => { depth -= 1; if depth == 0 { end = i; } }
            _ if depth == 0 => break,
            _ => {}
        }
    }
    callee[..end].trim_end().rsplit(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).next().unwrap_or("")
}

/// The calls the instances decide leave the open ones, unless one of them does not say.
fn apply(graph: &mut CodeGraph, answers: &BTreeMap<(NodeId, String), Answer>, incomplete: &HashSet<NodeId>) {
    let mut of: BTreeMap<NodeId, HashMap<&str, &Answer>> = BTreeMap::new();
    for ((id, site), answer) in answers {
        of.entry(*id).or_default().insert(site, answer);
    }
    for (id, answers) in of {
        let Ok(node) = graph.get_node(id) else { continue };
        let p = node.properties.clone();
        let Some(raw) = p.get_string("unresolved_call_sites").map(str::to_owned) else { continue };
        let Ok(sites) = serde_json::from_str::<Vec<Value>>(&raw) else { continue };
        let mut edges = Vec::new();
        let mut remaining = Vec::new();
        for mut site in sites {
            let Some(answer) = site["callSiteId"].as_str().and_then(|s| answers.get(s)).filter(|a| !a.targets.is_empty() && a.targets.len() <= 64) else {
                remaining.push(site);
                continue;
            };
            for target in answer.targets.iter().filter(|t| **t != id || site["callee"].as_str().is_some()) {
                edges.push((*target, answer.targets.len(), site.clone()));
            }
            if answer.open || incomplete.contains(&id) {
                site["memberReason"] = json!("instance_open");
                remaining.push(site);
            }
        }
        if edges.is_empty() {
            continue;
        }
        let names: HashSet<&str> = remaining.iter().filter_map(|s| s["callee"].as_str()).collect();
        let calls: Vec<String> = p.get_string_list_compat("unresolved_calls").unwrap_or_default().into_iter().filter(|c| names.contains(c.as_str())).collect();
        let original = p.get_string(CROSS_FILE_ORIGINAL).map(str::to_owned).unwrap_or_else(|| json!({
            "sites": raw, "calls": p.get_string_list_compat("unresolved_calls"), "count": p.get_int("unresolved_count"),
        }).to_string());
        let props = p.with(CROSS_FILE_ORIGINAL, original).with("unresolved_call_sites", serde_json::to_string(&remaining).unwrap_or_default())
            .with("unresolved_calls", calls).with("unresolved_count", remaining.len() as i64);
        let _ = graph.update_node_properties(id, props);
        for (target, alternatives, site) in edges {
            let mut edge = codegraph::PropertyMap::new().with("resolver_evidence_version", 1i64).with("resolution_status", "resolved_static")
                .with("resolver", INSTANCE_CALL).with("resolved_by", INSTANCE_CALL).with("binding", site["callee"].as_str().unwrap_or("").to_owned()).with("is_direct", "true");
            for (from, to) in [("line", "call_site_line"), ("endLine", "call_site_end_line"), ("column", "call_site_column"), ("endColumn", "call_site_end_column")] {
                if let Some(value) = site[from].as_i64() {
                    edge = edge.with(to, value);
                }
            }
            if let Some(line) = site["nameLine"].as_i64() {
                edge = edge.with("call_site_line", line);
            }
            if let Some(id) = site["callSiteId"].as_str() {
                edge = edge.with("call_site_id", id.to_owned());
            }
            if alternatives > 1 {
                edge = super::super::type_flow::alternative_props(edge, "dispatch", alternatives);
            }
            let _ = graph.add_edge(id, target, EdgeType::Calls, edge);
        }
    }
}
