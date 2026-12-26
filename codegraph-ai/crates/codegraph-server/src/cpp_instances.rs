// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! the types of C++ with their template arguments.
//!
//! A type is written in one absolute form: `const ::ns::Table<int,::ns::Pear>::Entry*`. Names of the repository start with `::`,
//! those of a library keep their own (`std::vector<…>`), built-in types are their words, `=x` is a value given to a template, `'T` a
//! parameter of the template the caller is in, `?` a part that is not known. The class of such a type is its primary template or the
//! specialization its arguments select, with the argument each parameter stands for: members, member types, bases and results are
//! read in that light. Whatever the sources do not decide is `None`, and the call stays open.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use codegraph::{CodeGraph, EdgeType, NodeId, NodeType};

use super::{plain_name, DirectiveIndex, Members};

/// The argument a template parameter stands for.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Arg {
    One(String),
    Pack(Vec<String>),
    Unknown,
}

pub(super) type Env = Vec<(String, Arg)>;

/// A parameter of a template header.
#[derive(Clone, Debug)]
pub(super) struct Param {
    pub kind: Kind,
    pub pack: bool,
    pub name: String,
    pub default: String,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Kind {
    Type,
    Value,
    Template,
}

pub(super) struct ClassInfo {
    /// the name as the graph has it, without spaces (`n::Table<T*>::Entry`)
    pub raw: String,
    pub path: String,
    pub lines: (i64, i64),
    pub params: Vec<Param>,
    /// the arguments of a specialization, as written
    pub special: Option<String>,
    /// what the header asks (`requires`, a concept before a parameter)
    pub asks: Vec<String>,
    pub bases: Vec<String>,
    pub names: HashSet<String>,
    pub usings: Vec<String>,
    /// every name the body declares is in `names`
    pub known: bool,
    pub local: bool,
    /// written under conditions the plain build does not meet
    pub other_build: bool,
}

pub(super) struct Field {
    pub name: String,
    pub written: String,
    pub line: i64,
    pub fixed: bool,
    /// `mutable`: written also through a `const` object
    pub mutable: bool,
    /// `not is_void_v<V>` of `static constexpr bool has_value = not is_void_v<V>;`
    pub value: Option<String>,
}

/// `View(T&...) -> View<T...>;`
pub(super) struct Guide {
    pub path: String,
    pub template: Vec<Param>,
    /// as written, `=` at the end of one with a default
    pub params: Vec<String>,
    pub result: String,
}

/// The classes, aliases, fields and operators of the C++ sources, by the names templates and specializations have.
#[derive(Default)]
pub(super) struct Index {
    pub classes: HashMap<NodeId, ClassInfo>,
    pub(super) by_raw: HashMap<String, Vec<NodeId>>,
    /// the specializations of the class template of that name (without arguments)
    special: HashMap<String, Vec<NodeId>>,
    locals: HashMap<String, Vec<NodeId>>,
    /// the aliases a class declares
    member_types: HashMap<NodeId, Vec<(String, NodeId)>>,
    /// the aliases of namespaces, by qualified name
    pub(super) aliases: HashMap<String, Vec<NodeId>>,
    pub fields: HashMap<NodeId, Vec<Field>>,
    pub functions: HashMap<NodeId, Vec<NodeId>>,
    /// the free operators and literals: `operator+` -> (namespace, function)
    pub operators: HashMap<String, Vec<(String, NodeId)>>,
    /// the operators a class defines as `friend`s in its body, found through its objects only
    pub friends: HashMap<NodeId, Vec<(String, NodeId)>>,
    /// `a` -> `v2` of `namespace a { inline namespace v2 {`
    pub inline: HashMap<String, Vec<String>>,
    /// whether the variables of namespaces are written `const`, by their whole name
    pub constants: HashMap<String, bool>,
    /// the functions defined as `EBML::size() {…}` after `using namespace TagLib;`, by their whole name
    pub elsewhere: HashMap<String, Vec<(NodeId, String)>>,
    /// the macros the sources define
    macros: HashSet<String>,
    /// the variables written in more than one way
    unsure: HashSet<String>,
    /// what the constants of the namespaces and the macros without parameters are defined as; None: in several ways
    pub values: HashMap<String, Option<String>>,
    pub macro_values: HashMap<String, Option<String>>,
    /// `#define TYPE_OF(T) T`: the parameters and the text of the macros that may write a type
    macro_types: HashMap<String, Option<(Vec<String>, String)>>,
    /// the names of the classes, without what is around them
    leaves: HashSet<String>,
    /// the explicit specializations of free function templates (`template <> int run<Fast>()`), by the name of the template
    pub specializations: HashMap<String, Vec<(NodeId, String)>>,
    /// the deduction guides, by the class
    pub guides: HashMap<String, Vec<Guide>>,
    memo: RefCell<((String, usize), HashMap<String, Option<Rc<Instance>>>)>,
    /// for the same sources: the bases of a class, and the arguments of a class with the defaults (as they are while they are read)
    bases: RefCell<HashMap<String, Rc<Vec<Option<String>>>>>,
    filled: RefCell<HashMap<String, Vec<String>>>,
}

/// A class with the arguments its parameters (and those of the classes around it) stand for.
pub(super) struct Instance {
    pub class: NodeId,
    pub env: Env,
}

/// Where a written type is read: inside a class or namespace, with the parameters of a function template.
#[derive(Clone, Default)]
pub(super) struct Scope {
    /// `::ns::Table<int,…>`; empty for the global namespace
    pub path: String,
    pub env: Env,
}

/// What the sources of a site see.
#[derive(Clone, Copy)]
pub(super) struct View<'a> {
    pub visible: &'a HashSet<String>,
    pub path: &'a str,
    /// the first line of the caller and the line of the site
    pub lines: (i64, i64),
    pub directives: &'a DirectiveIndex,
}

enum Named {
    Namespace(String),
    Type(String),
}

pub(super) fn split_top(s: &str, at: char) -> Vec<String> {
    let (mut depth, mut current, mut out) = (0i32, String::new(), Vec::new());
    let mut last = ' ';
    for c in s.chars() {
        match c {
            '<' | '(' | '[' | '{' => depth += 1,
            '>' if last == '-' => {}
            '>' | ')' | ']' | '}' => depth -= 1,
            _ if c == at && depth == 0 => {
                out.push(std::mem::take(&mut current).trim().to_owned());
                last = c;
                continue;
            }
            _ => {}
        }
        last = c;
        current.push(c);
    }
    if !current.trim().is_empty() || !out.is_empty() {
        out.push(current.trim().to_owned());
    }
    out
}

/// `::a::B<int>::C` -> [(`a`, None), (`B`, Some(`int`)), (`C`, None)]
fn segments(path: &str) -> Vec<(String, Option<String>)> {
    let (mut depth, mut current, mut parts) = (0i32, String::new(), Vec::new());
    let chars: Vec<char> = path.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '<' | '(' => depth += 1,
            '>' | ')' => depth -= 1,
            ':' if depth == 0 && chars.get(i + 1) == Some(&':') => {
                parts.push(std::mem::take(&mut current));
                i += 2;
                continue;
            }
            _ => {}
        }
        current.push(chars[i]);
        i += 1;
    }
    parts.push(current);
    parts.into_iter().map(|p| p.trim().to_owned()).filter(|p| !p.is_empty()).map(|p| {
        let p = p.strip_prefix("template ").unwrap_or(&p).to_owned();
        match p.find('<').filter(|_| p.ends_with('>') && !p.starts_with("operator")) {
            Some(i) => (p[..i].trim().to_owned(), Some(p[i + 1..p.len() - 1].trim().to_owned())),
            None => (p, None),
        }
    }).collect()
}

fn joined(parts: &[(String, Option<String>)]) -> String {
    parts.iter().map(|(name, args)| match args {
        Some(args) => format!("::{name}<{args}>"),
        None => format!("::{name}"),
    }).collect()
}

/// The path around the last segment (`::a::B<int>::C` -> `::a::B<int>`).
pub(super) fn parent_of(path: &str) -> String {
    let mut parts = segments(path);
    parts.pop();
    joined(&parts)
}

/// Without template arguments and leading `::`.
pub(super) fn bare_path(path: &str) -> String {
    segments(path).into_iter().map(|(name, _)| name).collect::<Vec<_>>().join("::")
}

/// The parts of a type: `const`, its name, the number of pointers, the reference.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Parts {
    pub constant: bool,
    pub base: String,
    pub pointers: usize,
    pub reference: &'static str,
}

impl Parts {
    pub fn text(&self) -> String {
        format!("{}{}{}{}", if self.constant { "const " } else { "" }, self.base, "*".repeat(self.pointers), self.reference)
    }
}

/// The parts of a written type; None for a form that is none of these (an array, a member pointer).
pub(super) fn parts(written: &str) -> Option<Parts> {
    let mut s = written.trim().to_owned();
    while let Some(open) = s.find("[[") {
        let close = s[open..].find("]]").map(|i| open + i + 2)?;
        s.replace_range(open..close, " ");
    }
    while let Some(open) = s.find("/*") {
        let close = s[open..].find("*/").map(|i| open + i + 2)?;
        s.replace_range(open..close, " ");
    }
    let mut reference = "";
    let mut pointers = 0;
    let mut constant = false;
    loop {
        s = s.trim_end().to_owned();
        if let Some(rest) = s.strip_suffix("&&") {
            (reference, s) = ("&&", rest.to_owned());
        } else if let Some(rest) = s.strip_suffix('&') {
            (reference, s) = ("&", rest.to_owned());
        } else if let Some(rest) = s.strip_suffix('*') {
            // (`T* const*`: the inner pointer's own `const` says nothing of what is reached)
            constant = false;
            (pointers, s) = (pointers + 1, rest.to_owned());
        } else if let Some(rest) = s.strip_suffix("const").or_else(|| s.strip_suffix("volatile")).filter(|r| r.is_empty() || r.ends_with([' ', '*', '>'])) {
            constant = s.ends_with("const");
            s = rest.to_owned();
        } else {
            break;
        }
    }
    if s.ends_with(['*', '&']) {
        return None;
    }
    let mut words: Vec<&str> = Vec::new();
    let mut depth = 0i32;
    let mut rest: Vec<&str> = Vec::new();
    for word in s.split_whitespace() {
        if depth == 0 {
            match word {
                "const" => {
                    constant = true;
                    continue;
                }
                "volatile" | "typename" | "struct" | "class" | "enum" | "union" | "inline" | "static" | "constexpr" | "consteval" | "constinit" | "virtual" | "explicit"
                | "friend" | "mutable" | "extern" | "register" | "thread_local" => continue,
                _ => {}
            }
        }
        depth += word.matches(['<', '(']).count() as i32 - word.replace("->", "").matches(['>', ')']).count() as i32;
        words.push(word);
    }
    // (`LIB_API std::vector<int>`: the macro of a declaration)
    while words.len() > 1 && words[0].len() > 3 && words[0].contains('_') && words[0].bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_') {
        words.remove(0);
    }
    // (`std::vector<int> const`, `unsigned long`)
    std::mem::swap(&mut rest, &mut words);
    let mut base = String::new();
    for word in rest {
        let joins = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '\'';
        // (`std::unique_ptr<const ::Rule>`)
        if base.chars().last().is_some_and(joins) && word.chars().next().is_some_and(|c| joins(c) || c == ':' && base.ends_with("const")) {
            base.push(' ');
        }
        base.push_str(word);
    }
    if base.is_empty() || base.contains('[') || base.contains("(*") || base.contains("(&") {
        return None;
    }
    Some(Parts { constant, base, pointers, reference })
}

const BUILT_IN: [&str; 14] = ["void", "bool", "char", "signed", "unsigned", "short", "int", "long", "float", "double", "wchar_t", "char8_t", "char16_t", "char32_t"];

/// `unsigned long int` -> `unsigned long`, `std::uint32_t` -> `unsigned int`; None for another name.
pub(super) fn built_in(base: &str) -> Option<String> {
    let fixed = base.trim_start_matches("::").trim_start_matches("std::");
    if let Some(found) = match fixed {
        "uint32_t" => Some("unsigned int"),
        "int32_t" => Some("int"),
        "uint16_t" => Some("unsigned short"),
        "int16_t" => Some("short"),
        "uint8_t" => Some("unsigned char"),
        "int8_t" => Some("signed char"),
        "int64_t" | "ptrdiff_t" | "intptr_t" | "ssize_t" | "streamsize" => Some("int64_t"),
        "uint64_t" | "size_t" | "uintptr_t" => Some("uint64_t"),
        "nullptr_t" => Some("nullptr_t"),
        "byte" if base.contains("std::") => Some("std::byte"),
        _ => None,
    } {
        return Some(found.to_owned());
    }
    let words: Vec<&str> = base.split_whitespace().collect();
    if words.is_empty() || !words.iter().all(|w| BUILT_IN.contains(w)) {
        return None;
    }
    let has = |w: &str| words.contains(&w);
    let longs = words.iter().filter(|w| **w == "long").count();
    let core = if has("double") {
        return Some(if longs > 0 { "long double" } else { "double" }.to_owned());
    } else if has("char") {
        return Some(if has("unsigned") { "unsigned char" } else if has("signed") { "signed char" } else { "char" }.to_owned());
    } else if has("short") {
        "short"
    } else if longs > 1 {
        "long long"
    } else if longs == 1 {
        "long"
    } else if has("int") || has("signed") || has("unsigned") {
        "int"
    } else {
        return Some(words[0].to_owned());
    };
    Some(if has("unsigned") { format!("unsigned {core}") } else { core.to_owned() })
}

/// A value written as a template argument: `=3` for `3u`, `+3`; None for what is no literal.
fn literal(text: &str) -> Option<String> {
    let t = text.trim().trim_start_matches('+').trim();
    if matches!(t, "true" | "false") || t.starts_with('\'') && t.ends_with('\'') && t.len() > 2 {
        return Some(format!("={t}"));
    }
    let digits = t.trim_start_matches('-').trim();
    if !digits.starts_with(|c: char| c.is_ascii_digit()) || !digits.chars().all(|c| c.is_ascii_alphanumeric() || c == '\'') {
        return None;
    }
    let number = digits.replace('\'', "").to_ascii_lowercase();
    let number = if number.starts_with("0x") { number } else { number.trim_end_matches(['u', 'l', 'z']).to_owned() };
    Some(format!("={}{number}", if t.starts_with('-') { "-" } else { "" }))
}

pub(super) fn parameters(written: Option<Vec<String>>) -> Vec<Param> {
    written.unwrap_or_default().iter().filter_map(|p| {
        let mut parts = p.splitn(4, '|');
        let (kind, name, default, of) = (parts.next()?, parts.next()?, parts.next().unwrap_or(""), parts.next().unwrap_or(""));
        let base = kind.trim_end_matches("...");
        // (`Drawable T`: a parameter of an unknown "type" with a name like a type's stands for a type or a value: never told apart here)
        // (`std::integral T`: a type, asked to be of a concept of the library)
        let value = base == "value" && !of.is_empty() && !library_concept(of);
        Some(Param {
            kind: if value { Kind::Value } else if base == "template" { Kind::Template } else { Kind::Type },
            pack: kind.ends_with("..."),
            name: name.to_owned(),
            default: default.to_owned(),
        })
    }).collect()
}

/// `text` with some of its names replaced.
fn renamed(text: &str, names: &[(String, String)]) -> String {
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find(word) {
        let (before, from) = rest.split_at(at);
        let end = from.find(|c| !word(c)).unwrap_or(from.len());
        out.push_str(before);
        out.push_str(names.iter().find(|(a, _)| *a == from[..end]).map_or(&from[..end], |(_, b)| b));
        rest = &from[end..];
    }
    out + rest
}

pub(super) fn lookup<'e>(env: &'e Env, name: &str) -> Option<&'e Arg> {
    env.iter().rev().find(|(n, _)| n == name).map(|(_, a)| a)
}

/// Part of the type is not known.
pub(super) fn unsure(t: &str) -> bool {
    t.contains(['?', '\''])
}

impl Index {
    pub fn new(graph: &CodeGraph, directives: &DirectiveIndex) -> Self {
        let mut index = Index::default();
        let mut conditional: Vec<(NodeId, String)> = Vec::new();
        let mut macros: Vec<(String, String, Option<String>)> = Vec::new();
        let mut forward: Vec<(String, Vec<Param>)> = Vec::new();
        index.macros = graph.iter_nodes().filter(|(_, n)| n.properties.get_string("cpp_kind") == Some("macro")).filter_map(|(_, n)| n.properties.get_string("name").map(str::to_owned)).collect();
        let compact = |s: &str| s.split_whitespace().collect::<String>();
        let mut functions: Vec<(String, String, Option<(Vec<String>, String)>)> = Vec::new();
        for (id, n) in graph.iter_nodes() {
            let p = &n.properties;
            if p.get_string("cpp_kind") == Some("macro") {
                if let Some(name) = p.get_string("name") {
                    let conditions = p.get_string("cpp_conditions").unwrap_or("").to_owned();
                    if p.get_string("macro_kind") == Some("function") {
                        let parameters = super::macro_functions::list_value(p, "parameters").unwrap_or_default();
                        functions.push((name.to_owned(), conditions, p.get_string("cpp_macro_body").filter(|b| b.len() < 200 && !b.contains(['#', ';', '{'])).map(|b| (parameters, b.trim().to_owned()))));
                    } else {
                        macros.push((name.to_owned(), conditions, p.get_string("cpp_macro_value").map(str::to_owned)));
                    }
                }
                continue;
            }
            if n.node_type == NodeType::Class && p.contains_key("cpp_member_lookup") && p.contains_key("body_prefix") {
                let (Some(name), Some(path)) = (p.get_string("name"), p.get_string("path")) else { continue };
                let raw = compact(name);
                let local = p.get_string("cpp_member_lookup") == Some("local_class") || p.get_string("cpp_member_lookup") == Some("class_scope_unproven") && raw.contains("_anonymous@");
                let special = raw.ends_with('>').then(|| segments(&raw).pop().and_then(|(_, args)| args)).flatten();
                let lines = (p.get_int("line_start").unwrap_or(0), p.get_int("line_end").unwrap_or(0));
                if p.get_string("cpp_member_lookup") == Some("local_class") {
                    index.locals.entry(raw.rsplit("::").next().unwrap_or(&raw).to_owned()).or_default().push(id);
                } else if special.is_some() {
                    let mut around = segments(&raw);
                    if let Some(last) = around.last_mut() {
                        last.1 = None;
                    }
                    index.special.entry(joined(&around).trim_start_matches("::").to_owned()).or_default().push(id);
                } else {
                    index.by_raw.entry(raw.clone()).or_default().push(id);
                }
                let mut asks = p.get_string_list_compat("cpp_class_requires").unwrap_or_default();
                asks.extend(p.get_string_list_compat("cpp_template_parameters").unwrap_or_default().iter().filter_map(|w| {
                    let parts: Vec<&str> = w.splitn(4, '|').collect();
                    parts.get(3).filter(|of| library_concept(of)).map(|of| {
                        let (concept, rest) = of.split_once('<').map_or((*of, String::new()), |(c, r)| (c, format!(",{}", r.trim_end_matches('>'))));
                        format!("{concept}<{}{rest}>", parts[1])
                    })
                }));
                index.classes.insert(id, ClassInfo {
                    asks,
                    raw, path: path.to_owned(), lines,
                    params: parameters(p.get_string_list_compat("cpp_template_parameters")),
                    special,
                    bases: p.get_string_list_compat("cpp_written_bases").unwrap_or_default(),
                    names: p.get_string_list_compat("cpp_member_names").unwrap_or_default().into_iter().collect(),
                    usings: p.get_string_list_compat("cpp_using_paths").unwrap_or_default(),
                    known: p.get_bool("cpp_members_unknown") != Some(true),
                    local,
                    other_build: false,
                });
                if let Some(conditions) = p.get_string("cpp_conditions") {
                    conditional.push((id, conditions.to_owned()));
                }
            } else if n.node_type == NodeType::Function && p.get_string("parent_class").is_none() && p.get_string("language") == Some("cpp") {
                let Some(name) = p.get_string("qualified_name").or_else(|| p.get_string("name")) else { continue };
                if let Some(at) = name.find("operator").filter(|at| *at == 0 || name[..*at].ends_with("::")) {
                    let op: String = name[at..].split_whitespace().collect();
                    if !op["operator".len()..].starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_') {
                        index.operators.entry(op).or_default().push((name[..at].trim_end_matches("::").to_owned(), id));
                    }
                } else if name.contains("::") && p.contains_key("body_prefix") && !directives.declares_namespace(&bare_path(&parent_of(&format!("::{name}")))) {
                    let path = p.get_string("path").unwrap_or("");
                    for space in directives.spaces_of(path) {
                        let whole = format!("{space}::{}", plain_name(name));
                        if whole.rsplit_once("::").is_some_and(|(around, _)| directives.declares_namespace(around)) {
                            index.elsewhere.entry(whole).or_default().push((id, path.to_owned()));
                        }
                    }
                } else if p.get_string("cpp_template_signature").is_some_and(|s| s.starts_with("template<>")) {
                    index.specializations.entry(plain_name(name)).or_default().push((id, p.get_string("path").unwrap_or("").to_owned()));
                }
            } else if n.node_type == NodeType::Variable && !p.contains_key("parent_class") && p.get_string("language") == Some("cpp") {
                let (Some(name), Some(signature)) = (p.get_string("qualified_name").or_else(|| p.get_string("name")), p.get_string("signature")) else { continue };
                let leaf = name.rsplit("::").next().unwrap_or(name);
                let head = signature.split(['=', '{']).next().unwrap_or("");
                let head = head.rfind(leaf).map_or(head, |at| &head[..at]);
                let of_pointed = head.split(['*', '&']).next().unwrap_or("");
                let constant = of_pointed.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).any(|w| w == "const" || w == "constexpr" && !head.contains('*'));
                // (`std::vector<const char*> v`: the `const` of an argument)
                let inside = of_pointed.split_once('<').is_some_and(|(before, _)| !before.contains("const") && of_pointed.contains("const"));
                let whole = plain_name(name);
                if constant {
                    let value = signature.split_once('=').map(|(_, v)| v.trim().trim_end_matches(';').trim().to_owned());
                    index.values.entry(whole.clone()).and_modify(|v| if *v != value { *v = None }).or_insert(value);
                }
                match index.constants.get(&whole) {
                    Some(before) if *before != constant => { index.unsure.insert(whole); }
                    _ if inside => { index.unsure.insert(whole); }
                    _ => { index.constants.insert(whole, constant); }
                }
            } else if n.node_type == NodeType::CodeFile {
                for written in p.get_string_list_compat("cpp_forward_templates").unwrap_or_default() {
                    let mut parts = written.split('\u{1f}').map(str::to_owned);
                    if let Some(name) = parts.next() {
                        forward.push((name.split_whitespace().collect(), parameters(Some(parts.collect()))));
                    }
                }
                for written in p.get_string_list_compat("cpp_deduction_guides").unwrap_or_default() {
                    if let Ok((name, header, params, result)) = serde_json::from_str::<(String, Vec<String>, Vec<String>, String)>(&written) {
                        index.guides.entry(name).or_default().push(Guide { path: p.get_string("path").unwrap_or("").to_owned(), template: parameters(Some(header)), params, result });
                    }
                }
                for space in p.get_string_list_compat("cpp_inline_namespaces").unwrap_or_default() {
                    let (outer, leaf) = space.rsplit_once("::").unwrap_or(("", &space));
                    let all = index.inline.entry(outer.to_owned()).or_default();
                    if !all.iter().any(|n| n == leaf) {
                        all.push(leaf.to_owned());
                    }
                }
            }
        }
        // (a macro of a build that is not the plain one says nothing)
        macros.retain(|(_, conditions, _)| conditions.is_empty() || index.holds(conditions) != Some(false));
        for (name, _, body) in macros {
            index.macro_values.entry(name).and_modify(|v| if *v != body { *v = None }).or_insert(body);
        }
        functions.retain(|(_, conditions, _)| conditions.is_empty() || index.holds(conditions) != Some(false));
        for (name, _, body) in functions {
            index.macro_types.entry(name).and_modify(|v| if *v != body { *v = None }).or_insert(body);
        }
        for all in index.guides.values_mut() {
            all.sort_by(|a, b| (&a.path, &a.params, &a.result).cmp(&(&b.path, &b.params, &b.result)));
        }
        // the defaults written where the class is only declared
        forward.sort_by(|a, b| (&a.0, a.1.iter().map(|p| &p.default).collect::<Vec<_>>()).cmp(&(&b.0, b.1.iter().map(|p| &p.default).collect::<Vec<_>>())));
        for (name, params) in forward {
            for id in index.by_raw.get(&name).into_iter().flatten() {
                let Some(class) = index.classes.get_mut(id).filter(|c| c.params.len() == params.len()) else { continue };
                // (the names of the declaration may be others: `template <class T, class = std::allocator<T>> class Table;`)
                let names: Vec<(String, String)> = params.iter().zip(&class.params).filter(|(a, b)| !a.name.is_empty() && a.name != b.name).map(|(a, b)| (a.name.clone(), b.name.clone())).collect();
                for (own, given) in class.params.iter_mut().zip(&params) {
                    if own.default.is_empty() && !given.default.is_empty() {
                        own.default = renamed(&given.default, &names);
                    }
                }
            }
        }
        // `using namespace lib; class File::Private {…}`: a class of `lib::File`
        let mut elsewhere: Vec<(NodeId, String)> = Vec::new();
        for (id, c) in index.classes.iter().filter(|(_, c)| !c.local && c.special.is_none() && c.raw.contains("::")) {
            let around = c.raw.rsplit_once("::").map_or("", |(around, _)| around);
            if index.by_raw.contains_key(around) || directives.declares_namespace(around) || around.contains('<') {
                continue;
            }
            let found: Vec<String> = directives.spaces_of(&c.path).into_iter().filter(|space| index.by_raw.contains_key(&format!("{space}::{around}"))).collect();
            if let [space] = &found[..] {
                elsewhere.push((*id, format!("{space}::{}", c.raw)));
            }
        }
        for (id, raw) in elsewhere {
            let Some(info) = index.classes.get_mut(&id) else { continue };
            let before = std::mem::replace(&mut info.raw, raw.clone());
            if let Some(all) = index.by_raw.get_mut(&before) {
                all.retain(|other| *other != id);
            }
            index.by_raw.entry(raw).or_default().push(id);
        }
        // a free operator written inside the body of a class
        let mut bodies: HashMap<&str, Vec<(i64, i64, NodeId)>> = HashMap::new();
        for (id, c) in &index.classes {
            bodies.entry(c.path.as_str()).or_default().push((c.lines.0, c.lines.1, *id));
        }
        let mut friends: HashMap<NodeId, Vec<(String, NodeId)>> = HashMap::new();
        for (op, all) in &mut index.operators {
            all.retain(|(_, id)| {
                let Ok(node) = graph.get_node(*id) else { return true };
                let (Some(path), Some(line)) = (node.properties.get_string("path"), node.properties.get_int("line_start")) else { return true };
                let around = bodies.get(path).into_iter().flatten().filter(|(from, to, _)| *from <= line && line <= *to && from != to).min_by_key(|(from, to, id)| (to - from, *id));
                match around {
                    Some((.., class)) => { friends.entry(*class).or_default().push((op.clone(), *id)); false }
                    None => true,
                }
            });
        }
        for all in friends.values_mut() {
            all.sort();
        }
        index.friends = friends;
        for (id, conditions) in conditional {
            let other = index.holds(&conditions) == Some(false);
            if let Some(info) = index.classes.get_mut(&id) {
                info.other_build = other;
            }
        }
        // `template <class T> template <class U> class List<T>::Private {…}`: the arguments are the parameters of `List` itself
        let within: Vec<(NodeId, String)> = index.classes.iter().filter(|(_, c)| !c.local && c.raw.contains('<') && c.special.is_none()).filter_map(|(id, c)| {
            let around = parent_of(&format!("::{}", c.raw));
            let of_special = index.classes.values().any(|other| other.special.is_some() && format!("::{}", other.raw) == around);
            (!of_special).then(|| (*id, bare_path(&c.raw)))
        }).collect();
        for (id, raw) in within {
            index.by_raw.entry(raw.clone()).or_default().push(id);
            if let Some(info) = index.classes.get_mut(&id) {
                info.raw = raw;
            }
        }
        // `class ID3v2::Tag::Private {…}` after `using namespace TagLib;` is `TagLib::ID3v2::Tag::Private`
        let nested: Vec<(NodeId, String)> = index.classes.iter().filter(|(_, c)| !c.local && c.special.is_none()).filter_map(|(id, c)| {
            let (around, leaf) = c.raw.rsplit_once("::")?;
            if index.by_raw.contains_key(around) || directives.declares_namespace(around) {
                return None;
            }
            let spaces = directives.spaces_of(&c.path);
            let mut found: Vec<&String> = spaces.iter().filter(|space| index.by_raw.contains_key(&format!("{space}::{around}"))).collect();
            found.sort();
            found.dedup();
            let [space] = found[..] else { return None };
            Some((*id, format!("{space}::{around}::{leaf}")))
        }).collect();
        for (id, raw) in nested {
            index.by_raw.entry(raw.clone()).or_default().push(id);
            if let Some(info) = index.classes.get_mut(&id) {
                info.raw = raw;
            }
        }
        for (_, e) in graph.iter_edges().filter(|(_, e)| e.edge_type == EdgeType::Contains) {
            let Ok(target) = graph.get_node(e.target_id) else { continue };
            let p = &target.properties;
            let leaf = |s: &str| s.rsplit("::").next().unwrap_or(s).to_owned();
            if !index.classes.contains_key(&e.source_id) {
                continue;
            }
            match target.node_type {
                NodeType::Type => {
                    if let Some(name) = p.get_string("name") {
                        index.member_types.entry(e.source_id).or_default().push((leaf(name), e.target_id));
                    }
                }
                NodeType::Function if p.contains_key("parent_class") => index.functions.entry(e.source_id).or_default().push(e.target_id),
                NodeType::Variable if p.get_bool("is_field") == Some(true) => {
                    let (Some(name), Some(t)) = (p.get_string("name"), p.get_string("type_annotation")) else { continue };
                    let name = leaf(name);
                    let pointers = super::field_pointers(t, &name, p.get_string("signature").unwrap_or(""));
                    let written = p.get_string("cpp_field_class").unwrap_or(t);
                    index.fields.entry(e.source_id).or_default().push(Field {
                        written: format!("{written}{pointers}"),
                        line: p.get_int("line_start").unwrap_or(0),
                        fixed: p.get_bool("is_static") == Some(true),
                        mutable: p.get_string("signature").is_some_and(|s| s.split_whitespace().take_while(|w| !w.contains(['=', '('])).any(|w| w == "mutable")),
                        value: p.get_string("signature").filter(|s| s.contains("constexpr") || s.contains("const ")).and_then(|s| s.split_once('=')).map(|(_, v)| v.trim().trim_end_matches(';').trim().to_owned()),
                        name,
                    });
                }
                _ => {}
            }
        }
        for (id, n) in graph.iter_nodes().filter(|(_, n)| n.node_type == NodeType::Type && n.properties.get_string("language") == Some("cpp")) {
            let p = &n.properties;
            if p.contains_key("parent_class") {
                continue;
            }
            if let Some(name) = p.get_string("qualified_name").or_else(|| p.get_string("name")) {
                index.aliases.entry(plain_name(name)).or_default().push(id);
            }
        }
        for name in std::mem::take(&mut index.unsure) {
            index.constants.remove(&name);
        }
        index.leaves = index.classes.values().filter_map(|c| segments(&c.raw).pop()).map(|(name, _)| name).collect();
        for all in index.by_raw.values_mut().chain(index.special.values_mut()).chain(index.locals.values_mut()).chain(index.aliases.values_mut()).chain(index.functions.values_mut()) {
            all.sort_unstable();
        }
        for all in index.member_types.values_mut() {
            all.sort();
        }
        for all in index.operators.values_mut() {
            all.sort();
        }
        for all in index.specializations.values_mut().chain(index.elsewhere.values_mut()) {
            all.sort();
        }
        for all in index.inline.values_mut() {
            all.sort();
        }
        for all in index.fields.values_mut() {
            all.sort_by(|a, b| (a.line, &a.name, &a.written).cmp(&(b.line, &b.name, &b.written)));
        }
        index
    }
}

impl Index {
    pub fn forget(&self) {
        *self.memo.borrow_mut() = Default::default();
        self.bases.borrow_mut().clear();
        self.filled.borrow_mut().clear();
    }

    /// a class written in a template (`Table<T>::Entry`).
    pub fn within_template(&self, class: NodeId) -> bool {
        let Some(info) = self.classes.get(&class) else { return false };
        let mut around = info.raw.as_str();
        while let Some((outer, _)) = around.rsplit_once("::") {
            if self.by_raw.get(outer).into_iter().flatten().any(|c| self.classes.get(c).is_some_and(|c| !c.params.is_empty())) {
                return true;
            }
            around = outer;
        }
        false
    }

    /// Whether the plain build on Linux meets the conditions (`cpp_conditions`): a macro no source defines is not defined. None: not known.
    fn holds(&self, conditions: &str) -> Option<bool> {
        let keys: Vec<Vec<(String, bool)>> = serde_json::from_str(conditions).ok()?;
        let all: Vec<Option<bool>> = keys.iter().flatten().map(|(text, taken)| self.condition_value(text).map(|v| (v != 0) == *taken)).collect();
        if all.contains(&Some(false)) { Some(false) } else if all.contains(&None) { None } else { Some(true) }
    }

    fn defined(&self, name: &str) -> Option<bool> {
        const BUILT_IN: [&str; 9] = ["__cplusplus", "__linux__", "__linux", "__unix__", "__GNUC__", "__x86_64__", "__LP64__", "__ELF__", "__SIZEOF_INT128__"];
        if BUILT_IN.contains(&name) {
            return Some(true);
        }
        // (what the compiler or the library may define)
        if name.starts_with("__cpp") || name.starts_with("__has") || name.starts_with("__SSE") || name.starts_with("__AVX") || name == "__clang__" || name == "NDEBUG" {
            return None;
        }
        (!self.macros.contains(name)).then_some(false)
    }

    /// The value of a preprocessor condition; None when it depends on what is not known.
    fn condition_value(&self, text: &str) -> Option<i64> {
        let mut tokens: Vec<String> = Vec::new();
        let chars: Vec<char> = text.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            if c.is_ascii_alphanumeric() || c == '_' {
                let from = i;
                while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                    i += 1;
                }
                tokens.push(chars[from..i].iter().collect());
                continue;
            }
            let two: String = chars[i..chars.len().min(i + 2)].iter().collect();
            if matches!(two.as_str(), "&&" | "||" | "==" | "!=" | "<=" | ">=") {
                tokens.push(two);
                i += 2;
                continue;
            }
            if !c.is_whitespace() {
                tokens.push(c.to_string());
            }
            i += 1;
        }
        let mut at = 0;
        let value = self.condition_or(&tokens, &mut at)?;
        (at == tokens.len()).then_some(value)?
    }

    /// (the outer Option: a form that is not read; the inner: a value that is not known)
    fn condition_or(&self, t: &[String], at: &mut usize) -> Option<Option<i64>> {
        let mut left = self.condition_and(t, at)?;
        while t.get(*at).is_some_and(|x| x == "||") {
            *at += 1;
            let right = self.condition_and(t, at)?;
            left = match (left, right) { (Some(a), _) if a != 0 => Some(1), (_, Some(b)) if b != 0 => Some(1), (Some(_), Some(_)) => Some(0), _ => None };
        }
        Some(left)
    }

    fn condition_and(&self, t: &[String], at: &mut usize) -> Option<Option<i64>> {
        let mut left = self.condition_compared(t, at)?;
        while t.get(*at).is_some_and(|x| x == "&&") {
            *at += 1;
            let right = self.condition_compared(t, at)?;
            left = match (left, right) { (Some(0), _) | (_, Some(0)) => Some(0), (Some(_), Some(_)) => Some(1), _ => None };
        }
        Some(left)
    }

    fn condition_compared(&self, t: &[String], at: &mut usize) -> Option<Option<i64>> {
        let left = self.condition_one(t, at)?;
        let Some(op) = t.get(*at).filter(|x| matches!(x.as_str(), "==" | "!=" | "<" | ">" | "<=" | ">=")).cloned() else { return Some(left) };
        *at += 1;
        let right = self.condition_one(t, at)?;
        Some(left.zip(right).map(|(a, b)| i64::from(match op.as_str() { "==" => a == b, "!=" => a != b, "<" => a < b, ">" => a > b, "<=" => a <= b, _ => a >= b })))
    }

    fn condition_one(&self, t: &[String], at: &mut usize) -> Option<Option<i64>> {
        let word = t.get(*at)?.clone();
        *at += 1;
        if word == "!" {
            return self.condition_one(t, at).map(|v| v.map(|v| i64::from(v == 0)));
        }
        if word == "(" {
            let inner = self.condition_or(t, at)?;
            *at += 1;
            return (t.get(*at - 1)? == ")").then_some(inner);
        }
        if word == "defined" {
            let paren = t.get(*at)? == "(";
            let name = t.get(*at + usize::from(paren))?.clone();
            *at += 1 + 2 * usize::from(paren);
            return Some(self.defined(&name).map(i64::from));
        }
        if word.starts_with(|c: char| c.is_ascii_digit()) {
            let digits = word.trim_end_matches(['L', 'l', 'U', 'u']);
            return Some(digits.parse().ok().or_else(|| i64::from_str_radix(digits.trim_start_matches("0x"), 16).ok()));
        }
        // (`__has_include(<x>)`, a macro with arguments)
        if t.get(*at).is_some_and(|x| x == "(") {
            return None;
        }
        Some(match word.as_str() {
            "__cplusplus" => Some(202_002),
            _ if self.defined(&word) == Some(false) => Some(0),
            _ => None,
        })
    }
}

/// Whether the plain build meets some conditions, given the macros the sources define.
pub(super) fn plain_build(macros: HashSet<String>) -> impl Fn(&str) -> Option<bool> {
    let index = Index { macros, ..Index::default() };
    move |conditions| index.holds(conditions)
}

/// The reader of types for one site.
#[derive(Clone, Copy)]
pub(super) struct Types<'a> {
    pub members: &'a Members,
    pub graph: &'a CodeGraph,
    pub view: View<'a>,
}

impl<'a> Types<'a> {
    fn index(&self) -> &'a Index {
        &self.members.index
    }

    fn sees(&self, path: &str) -> bool {
        self.view.visible.contains(path)
    }

    /// The scope inside the class `class`, its own parameters standing for themselves.
    pub fn own_scope(&self, class: NodeId) -> Option<Scope> {
        Some(Scope { path: self.own_path(class)?, env: Vec::new() })
    }

    fn own_path(&self, class: NodeId) -> Option<String> {
        let info = self.index().classes.get(&class)?;
        if info.local {
            return Some(self.local_path(class, info));
        }
        let mut around = segments(&info.raw);
        let special = around.last().is_some_and(|(_, args)| args.is_some());
        let mut path = String::new();
        let last = around.len().checked_sub(1)?;
        for (i, (name, args)) in around.iter_mut().enumerate() {
            let shown = match args {
                // (a specialization: its arguments as written, its parameters standing for themselves)
                Some(written) => {
                    let params = if i == last && special { &info.params[..] } else { &[] };
                    let scope = Scope { path: path.clone(), env: params.iter().map(|p| (p.name.clone(), Arg::One(format!("'{}", p.name)))).collect() };
                    Some(self.arguments(written, &scope, 0).join(","))
                }
                None => {
                    let key = format!("{path}::{name}");
                    let raw = bare_path(&key);
                    self.index().by_raw.get(&raw).and_then(|all| all.iter().find(|id| i != last || **id == class)).and_then(|id| self.index().classes.get(id))
                        .filter(|c| !c.params.is_empty()).map(|c| c.params.iter().map(|p| format!("'{}{}", p.name, if p.pack { "..." } else { "" })).collect::<Vec<_>>().join(","))
                }
            };
            path.push_str(&match shown {
                Some(args) => format!("::{name}<{args}>"),
                None => format!("::{name}"),
            });
        }
        Some(path)
    }

    fn local_path(&self, _class: NodeId, info: &ClassInfo) -> String {
        format!("::{}@{}", info.raw, info.lines.0)
    }

    /// What is kept of the classes is of the sources the site sees.
    fn at_view(&self) {
        let mut memo = self.index().memo.borrow_mut();
        // (what a class is depends on the files the site sees)
        let key = (self.view.path, std::ptr::from_ref(self.view.visible) as usize);
        if (memo.0.0.as_str(), memo.0.1) != key {
            *memo = ((key.0.to_owned(), key.1), HashMap::new());
            self.index().bases.borrow_mut().clear();
            self.index().filled.borrow_mut().clear();
        }
    }

    /// The class a type names, with its arguments (cached for the sources of one site's file).
    pub fn instance(&self, path: &str) -> Option<Rc<Instance>> {
        if !path.starts_with("::") {
            return None;
        }
        {
            self.at_view();
            let mut memo = self.index().memo.borrow_mut();
            if let Some(found) = memo.1.get(path) {
                return found.clone();
            }
            // (a class that needs itself to be read)
            memo.1.insert(path.to_owned(), None);
        }
        let found = self.read_instance(path).map(Rc::new);
        self.index().memo.borrow_mut().1.insert(path.to_owned(), found.clone());
        found
    }

    fn read_instance(&self, path: &str) -> Option<Instance> {
        let index = self.index();
        let mut around = segments(path);
        let (name, args) = around.pop()?;
        // a class of a function's block
        if let Some((leaf, line)) = name.rsplit_once('@').and_then(|(leaf, line)| Some((leaf, line.parse::<i64>().ok()?))) {
            let found = index.locals.get(leaf).into_iter().flatten().find(|id| index.classes.get(id).is_some_and(|c| c.lines.0 == line && c.path == self.view.path));
            if let Some(class) = found {
                return Some(Instance { class: *class, env: Vec::new() });
            }
        }
        let outside = joined(&around);
        let outer = if outside.is_empty() { None } else { self.instance(&outside) };
        let (prefix, mut env) = match &outer {
            Some(outer) => (index.classes.get(&outer.class)?.raw.clone(), outer.env.clone()),
            None => (bare_path(&outside), Vec::new()),
        };
        let key = if prefix.is_empty() { name } else { format!("{prefix}::{name}") };
        let given: Option<Vec<String>> = args.map(|a| split_top(&a, ','));
        let scope = Scope { path: outside, env: Vec::new() };
        let mut primaries: Vec<NodeId> = index.by_raw.get(&key).into_iter().flatten().copied().filter(|id| index.classes.get(id).is_some_and(|c| self.sees(&c.path))).collect();
        if primaries.len() > 1 {
            // (one definition per configuration, all in the site's own file or in one header: which one is not known)
            let own: Vec<NodeId> = primaries.iter().copied().filter(|id| index.classes.get(id).is_some_and(|c| c.path == self.view.path)).collect();
            if !own.is_empty() {
                primaries = own;
            }
            if primaries.len() > 1 {
                primaries.retain(|id| index.classes.get(id).is_some_and(|c| !c.other_build));
            }
        }
        let special: Vec<NodeId> = index.special.get(&key).into_iter().flatten().copied().filter(|id| index.classes.get(id).is_some_and(|c| self.sees(&c.path))).collect();
        let primary = match primaries[..] {
            [one] => Some(one),
            [] => None,
            _ => return None,
        };
        // the arguments with the defaults of the primary template
        let mut full = given.clone().unwrap_or_default();
        let mut bound = Vec::new();
        if let Some(class) = primary {
            let params = &index.classes.get(&class)?.params;
            bound = self.bind(params, &full, &scope, &env)?;
            if special.is_empty() || params.is_empty() {
                env.extend(bound);
                return Some(Instance { class, env });
            }
            full = bound.iter().flat_map(|(_, arg)| match arg {
                Arg::One(t) => vec![t.clone()],
                Arg::Pack(all) => all.clone(),
                Arg::Unknown => vec!["?".to_owned()],
            }).collect();
        }
        let mut chosen: Vec<(NodeId, Env)> = Vec::new();
        for class in special {
            let info = index.classes.get(&class)?;
            let patterns = split_top(info.special.as_deref()?, ',');
            let mut found: Env = Vec::new();
            match self.unify_all(&patterns, &full, &info.params, &mut found, &scope, true, 0) {
                Some(true) => {
                    let mut inside = scope.clone();
                    inside.env.extend(found.iter().cloned());
                    let holds: Vec<Option<bool>> = info.asks.iter().map(|a| self.condition(a, &inside, 0)).collect();
                    if holds.contains(&Some(false)) {
                        continue;
                    }
                    if holds.contains(&None) {
                        return None;
                    }
                    chosen.push((class, found));
                }
                Some(false) => {}
                // the source does not say whether it is the one
                None => return None,
            }
        }
        // (`template <> struct X<int>` before `template <class T> struct X<T*>`)
        if chosen.len() > 1 {
            // (the one the forms of all the others also take: `T*` before `T`, `Pair<T, T>` before `Pair<A, B>`)
            let narrower = |a: NodeId, b: NodeId| -> bool {
                let (Some(a), Some(b)) = (index.classes.get(&a), index.classes.get(&b)) else { return false };
                let (Some(own), Some(wide)) = (a.special.as_deref(), b.special.as_deref()) else { return false };
                let mut inside = scope.clone();
                inside.env.extend(a.params.iter().map(|p| (p.name.clone(), if p.pack { Arg::Pack(vec![format!("'{}", p.name)]) } else { Arg::One(format!("'{}", p.name)) })));
                let own = self.arguments(own, &inside, 0);
                !own.iter().any(|t| t.contains('?')) && self.unify_all(&split_top(wide, ','), &own, &b.params, &mut Vec::new(), &scope, true, 0) == Some(true)
            };
            let first: Vec<usize> = (0..chosen.len()).filter(|i| (0..chosen.len()).all(|o| o == *i || narrower(chosen[*i].0, chosen[o].0) && !narrower(chosen[o].0, chosen[*i].0))).collect();
            let [one] = first[..] else { return None };
            chosen = vec![chosen.swap_remove(one)];
        }
        match (chosen.pop(), primary) {
            (Some((class, found)), _) => {
                env.extend(found);
                Some(Instance { class, env })
            }
            (None, Some(class)) => {
                env.extend(bound);
                Some(Instance { class, env })
            }
            _ => None,
        }
    }

    /// What each parameter of a template stands for, given the arguments `given` (in the absolute form); None: too many arguments.
    pub fn bind(&self, params: &[Param], given: &[String], scope: &Scope, before: &Env) -> Option<Env> {
        let mut out: Env = Vec::new();
        let mut rest = given.iter();
        for p in params {
            let arg = if p.pack {
                Arg::Pack(rest.by_ref().cloned().collect())
            } else if let Some(t) = rest.next() {
                if t == "?" { Arg::Unknown } else { Arg::One(t.clone()) }
            } else if p.default.is_empty() {
                Arg::Unknown
            } else {
                let mut env = before.clone();
                env.extend(out.iter().cloned());
                env.extend(scope.env.iter().cloned());
                match self.arguments(&p.default, &Scope { path: scope.path.clone(), env }, 1).into_iter().next() {
                    Some(t) if t != "?" => Arg::One(t),
                    _ => Arg::Unknown,
                }
            };
            out.push((p.name.clone(), arg));
        }
        rest.next().is_none().then_some(out)
    }

    /// The template arguments `written`, in the absolute form; one that is not known is `?`.
    pub fn arguments(&self, written: &str, scope: &Scope, depth: usize) -> Vec<String> {
        let mut out = Vec::new();
        for text in split_top(written, ',') {
            if let Some(pattern) = text.strip_suffix("...") {
                let pattern = pattern.trim();
                let words: HashSet<&str> = pattern.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).collect();
                // (the packs of the function and of the classes around it)
                let mut env = self.environment(&scope.path);
                env.extend(scope.env.iter().cloned());
                let packs: Vec<(String, Vec<String>)> = env.iter().filter(|(n, _)| words.contains(n.as_str()))
                    .filter_map(|(n, a)| match a { Arg::Pack(all) => Some((n.clone(), all.clone())), _ => None }).collect();
                let Some(length) = packs.first().map(|(_, all)| all.len()) else {
                    out.push("?".to_owned());
                    continue;
                };
                for i in 0..length {
                    let mut inner = scope.clone();
                    for (name, all) in &packs {
                        inner.env.push((name.clone(), all.get(i).map_or(Arg::Unknown, |t| Arg::One(t.clone()))));
                    }
                    out.push(self.argument(pattern, &inner, depth));
                }
                continue;
            }
            out.push(self.argument(&text, scope, depth));
        }
        out
    }

    fn argument(&self, text: &str, scope: &Scope, depth: usize) -> String {
        if let Some(value) = literal(text) {
            return value;
        }
        // `std::is_array_v<T>`, `!std::is_same_v<T, U> && …`
        if depth < 12 && text.contains("std::is_") && !text.ends_with("::type") {
            if let Some(holds) = self.condition(text, scope, 0) {
                return format!("={holds}");
            }
        }
        // a function type (`int(Item)`)
        if let Some((result, params)) = text.strip_suffix(')').and_then(|t| t.split_once('(')).filter(|(r, _)| !r.trim().is_empty() && !r.contains('<') || text.ends_with(')') && !text.starts_with('(')) {
            if !params.starts_with(['*', '&']) {
                // (`domain(Type<T>{})`: a value the source computes)
                let Some(result) = self.canonical(result, scope, depth + 1) else { return "?".to_owned() };
                return format!("{result}({})", self.arguments(params, scope, depth + 1).join(","));
            }
        }
        if let Some(inner) = text.trim_end().strip_suffix("[]") {
            return self.canonical(inner, scope, depth + 1).map_or_else(|| "?".to_owned(), |t| format!("{t}[]"));
        }
        if let Some(found) = self.canonical(text, scope, depth + 1) {
            return found;
        }
        // an enumerator, a template given as an argument
        let named = text.trim().trim_start_matches("::");
        // `conditional_t<has_value, A, B>` with `static constexpr bool has_value = …`
        if !named.contains("::") {
            if let Some(holds) = self.condition(named, scope, 0) {
                return format!("={holds}");
            }
        }
        // `Id::Tag` with `Id` an enumeration of the class or of a base of it
        if let Some((of, leaf)) = named.rsplit_once("::") {
            if let Some(t) = self.canonical(of, scope, depth + 1).filter(|t| self.members.enum_nodes.contains_key(&bare_path(t))) {
                return format!("={t}::{leaf}");
            }
        }
        if named.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | ':')) && !named.is_empty() {
            for level in levels_of(&scope.path) {
                let key = if level.is_empty() { named.to_owned() } else { format!("{level}::{named}") };
                if self.members.enumerators.contains_key(&key) {
                    return format!("=::{key}");
                }
                if let Some((of, leaf)) = key.rsplit_once("::") {
                    if self.members.enum_nodes.contains_key(of) {
                        return format!("=::{of}::{leaf}");
                    }
                }
                if self.index().by_raw.contains_key(&key) || self.index().special.contains_key(&key) || self.is_alias_template(&key) {
                    return format!("::{key}");
                }
            }
            if named.starts_with("std::") {
                return named.to_owned();
            }
        }
        // `sizeof...(Ts) + 1`, `Traits<T>::size`
        let asked = text.contains("std::is_") || !named.contains("::") && !named.contains(['<', ' ', '(', '+', '-', '=', '!']) && self.index().values.get(named).is_none() && !self.index().macro_values.contains_key(named) && scope.path.is_empty();
        if !asked && depth < 8 && (!text.contains(['*', '&']) || text.contains(" * ") || text.contains(" && ")) {
            if let Some(v) = self.constant(text, scope, depth + 1) {
                return if super::constants::boolean(text) { format!("={}", v != 0) } else { format!("={v}") };
            }
        }
        "?".to_owned()
    }

    /// What the parameters of the classes on `path` stand for.
    pub fn environment(&self, path: &str) -> Env {
        self.instance(path).map(|i| i.env.clone()).unwrap_or_default()
    }

    /// `template <class T> using Row = std::vector<T>;`
    pub fn is_alias_template(&self, path: &str) -> bool {
        self.index().aliases.get(path.trim_start_matches("::")).is_some_and(|all| all.iter().any(|id| self.graph.get_node(*id).is_ok_and(|n| n.properties.contains_key("cpp_template_parameters"))))
    }

    /// A member function of the class is written `virtual`.
    fn has_virtual(&self, class: NodeId) -> Option<bool> {
        Some(self.index().functions.get(&class).into_iter().flatten().any(|f| self.graph.get_node(*f).is_ok_and(|n| n.properties.get_bool("is_virtual") == Some(true)
            || n.properties.get_string("signature").is_some_and(|s| s.contains("virtual ") || s.contains(" override")))))
    }

    /// The path `written` names a namespace.
    pub fn is_namespace(&self, written: &str, scope: &Scope) -> bool {
        let plain = bare_path(written);
        plain == "std" || levels_of(&scope.path).iter().any(|level| self.view.directives.declares_namespace(&if level.is_empty() { plain.clone() } else { format!("{level}::{plain}") }))
    }

    /// The absolute form of the type `written` read in `scope`; None when it is not known.
    pub fn canonical(&self, written: &str, scope: &Scope, depth: usize) -> Option<String> {
        if depth > 16 || written.len() > 4000 {
            return None;
        }
        // (`TYPE_OF(T)`: a macro of the repository around the type)
        if let Some((name, rest)) = written.trim().split_once('(').filter(|(name, rest)| rest.ends_with(')') && !name.is_empty() && name.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')) {
            let (params, body) = self.index().macro_types.get(name)?.as_ref()?;
            let args = split_top(rest.strip_suffix(')')?, ',');
            if params.len() != args.len() {
                return None;
            }
            let names: Vec<(String, String)> = params.iter().cloned().zip(args).collect();
            return self.canonical(&renamed(body, &names), scope, depth + 1);
        }
        let shape = parts(written)?;
        let base = if let Some(found) = built_in(&shape.base) {
            found
        } else {
            self.named(&shape.base, scope, depth)?
        };
        // (`const T` with `T = X*`: the pointer is `const`, not what it reaches)
        let mut inner = parts(&base).filter(|_| !base.starts_with('=') && !base.ends_with(')')).unwrap_or(Parts { constant: false, base: base.clone(), pointers: 0, reference: "" });
        inner.constant |= shape.constant && inner.pointers == 0;
        inner.pointers += shape.pointers;
        if shape.pointers > 0 {
            inner.reference = "";
        }
        if !shape.reference.is_empty() {
            inner.reference = if shape.reference == "&" || inner.reference == "&" { "&" } else { "&&" };
        }
        Some(inner.text())
    }

    /// The type the path `base` names (`Entry`, `Traits<T>::Type`).
    fn named(&self, base: &str, scope: &Scope, depth: usize) -> Option<String> {
        if depth > 16 || base.is_empty() || base.starts_with(['=', '?']) {
            return None;
        }
        if base.starts_with('\'') {
            return Some(base.to_owned());
        }
        // (already absolute: as the arguments given to a template are)
        if let Some(inner) = base.strip_prefix("decltype(").and_then(|r| r.strip_suffix(')')) {
            let _ = inner;
            return None;
        }
        let global = base.starts_with("::");
        let path = segments(base);
        if path.len() > 1 && !global {
            // (a namespace of that name that does not hold the rest is not the one meant: a source read with its macros unknown may open
            // one that is not there)
            let mut around = segments(&scope.path);
            let mut from = scope.clone();
            // (the arguments are read where the name is written, whatever level holds it)
            let args = self.arguments_of(&path, scope, depth);
            loop {
                if let Some(found) = self.named_from(&path, &args, false, &from, depth) {
                    return Some(found);
                }
                if around.pop().is_none() {
                    return None;
                }
                from.path = joined(&around);
            }
        }
        self.named_from(&path, &self.arguments_of(&path, scope, depth), global, scope, depth)
    }

    fn arguments_of(&self, path: &[(String, Option<String>)], scope: &Scope, depth: usize) -> Vec<Option<Vec<String>>> {
        path.iter().map(|(_, args)| args.as_ref().map(|a| self.arguments(a, scope, depth + 1))).collect()
    }

    fn named_from(&self, path: &[(String, Option<String>)], args: &[Option<Vec<String>>], global: bool, from: &Scope, depth: usize) -> Option<String> {
        let mut rest = path.iter().zip(args).map(|((name, _), args)| (name.as_str(), args));
        let (first, args) = rest.next()?;
        let mut current = self.first(first, args.as_deref(), global, from, depth, path.len() > 1)?;
        for (name, args) in rest {
            current = match current {
                Named::Namespace(space) => self.declared(&space, name, args.as_deref(), depth)?,
                Named::Type(t) => Named::Type(self.member_type(&t, name, args.as_deref(), depth)?),
            };
        }
        match current {
            Named::Type(t) => Some(t),
            Named::Namespace(_) => None,
        }
    }

    fn first(&self, name: &str, args: Option<&[String]>, global: bool, scope: &Scope, depth: usize, qualified: bool) -> Option<Named> {
        if global {
            return self.declared("", name, args, depth).or_else(|| self.library(name, args));
        }
        let given = |arg: &Arg| -> Option<Named> {
            match arg {
                // (`Vector`, an alias of a template, given for a parameter that is a template)
                Arg::One(t) if args.is_some() && !t.contains('<') && self.index().aliases.contains_key(t.trim_start_matches("::")) => {
                    let (space, leaf) = t.rsplit_once("::")?;
                    self.declared(space, leaf, args, depth + 1)
                }
                // (a template given for a template parameter)
                Arg::One(t) => Some(Named::Type(match args {
                    Some(args) => format!("{t}<{}>", args.join(",")),
                    None => t.clone(),
                })),
                _ => None,
            }
        };
        if let Some(arg) = lookup(&scope.env, name) {
            return given(arg);
        }
        // the classes and enumerations of the caller's blocks
        let index = self.index();
        if let Some(all) = index.locals.get(name).filter(|_| args.is_none()) {
            let (from, to) = self.view.lines;
            let near = all.iter().filter_map(|id| index.classes.get(id).map(|c| (*id, c))).filter(|(_, c)| c.path == self.view.path && c.lines.0 >= from && c.lines.0 <= to).max_by_key(|(_, c)| c.lines.0);
            if let Some((id, info)) = near {
                return Some(Named::Type(self.local_path(id, info)));
            }
        }
        let mut around = segments(&scope.path);
        loop {
            let level = joined(&around);
            if let Some(here) = (!level.is_empty()).then(|| self.instance(&level)).flatten() {
                if let Some(arg) = lookup(&here.env, name) {
                    return given(arg);
                }
                // the class itself, inside it
                if around.last().is_some_and(|(leaf, _)| leaf == name) {
                    return Some(Named::Type(match args {
                        Some(args) => format!("{}::{name}<{}>", parent_of(&level), args.join(",")),
                        None => level,
                    }));
                }
                match self.nested(&level, &here, name, args, depth) {
                    Some(found) => return found.map(Named::Type),
                    None => {}
                }
            } else if let Some(found) = self.declared(&level, name, args, depth) {
                return Some(found);
            }
            if around.pop().is_none() {
                break;
            }
        }
        let start = bare_path(&scope.path);
        // a namespace alias, the using-declarations and using-directives in force
        let view = &self.view;
        if qualified {
            match view.directives.alias(view.visible, view.path, &start, name, view.lines.1) {
                super::AliasLookup::Namespace(target) => return Some(Named::Namespace(format!("::{target}"))),
                super::AliasLookup::Open => return None,
                super::AliasLookup::None => {}
            }
        }
        let mut found: Vec<String> = Vec::new();
        for (at, written) in view.directives.declarations_of(view.visible, view.path, &start, name, view.lines.1) {
            if written == name {
                continue;
            }
            let whole = match args {
                Some(args) => format!("{written}<{}>", args.join(",")),
                None => written,
            };
            found.extend(self.named(&whole, &Scope { path: if at.is_empty() { String::new() } else { format!("::{at}") }, env: Vec::new() }, depth + 1));
        }
        if let Some(Some(nominated)) = view.directives.nominated(view.visible, view.path, &start, view.lines.1, name) {
            let mut spaces: Vec<String> = Vec::new();
            for (_, space) in nominated {
                match self.declared(&format!("::{space}"), name, args, depth) {
                    Some(Named::Type(t)) => found.push(t),
                    // (`ID3v2::Tag` after `using namespace TagLib;`)
                    Some(Named::Namespace(inner)) if qualified && !spaces.contains(&inner) => spaces.push(inner),
                    _ => {}
                }
            }
            if let ([one], true) = (&spaces[..], found.is_empty()) {
                return Some(Named::Namespace(one.clone()));
            }
        }
        found.sort();
        found.dedup();
        match &found[..] {
            [one] => Some(Named::Type(one.clone())),
            [] => self.library(name, args),
            _ => None,
        }
    }

    /// A name no source of the repository declares: a namespace of a library.
    fn library(&self, name: &str, args: Option<&[String]>) -> Option<Named> {
        if matches!(name, "std" | "absl" | "boost" | "folly" | "fmt" | "nlohmann" | "google" | "testing" | "grpc" | "Qt" | "tl" | "nonstd") && args.is_none() {
            return Some(Named::Namespace(name.to_owned()));
        }
        // (`using namespace std;`, and no source declares the name)
        if STANDARD_NAMES.contains(&name) {
            return self.declared("std", name, args, 0);
        }
        // (the types of the C library)
        if matches!(name, "FILE" | "tm") && args.is_none() {
            return Some(Named::Type(name.to_owned()));
        }
        // (the classes of Qt are in no namespace)
        if name.len() > 2 && name.starts_with('Q') && name[1..].starts_with(|c: char| c.is_ascii_uppercase()) {
            return Some(Named::Type(match args {
                Some(args) => format!("{name}<{}>", args.join(",")),
                None => name.to_owned(),
            }));
        }
        None
    }

    /// The class, alias, enumeration or namespace `name` declares directly in the namespace `space` (`::a::b`, `std`, empty).
    fn declared(&self, space: &str, name: &str, args: Option<&[String]>, depth: usize) -> Option<Named> {
        let index = self.index();
        // (a source may add specializations to `std`: its names are the library's)
        if name == "std" && args.is_none() && space.is_empty() {
            return Some(Named::Namespace("std".to_owned()));
        }
        if !space.is_empty() && !space.starts_with("::") {
            let whole = format!("{space}::{name}");
            if args.is_none() && matches!(whole.as_str(), "std::filesystem" | "std::chrono" | "std::ranges" | "std::views" | "std::pmr" | "google::protobuf" | "std::literals" | "std::placeholders" | "std::experimental") {
                return Some(Named::Namespace(whole));
            }
            if let Some(found) = built_in(&whole) {
                return Some(Named::Type(found));
            }
            return self.standard_trait(&whole, args).map(Named::Type);
        }
        let outer = bare_path(space);
        let key = if outer.is_empty() { name.to_owned() } else { format!("{outer}::{name}") };
        let seen = |id: &NodeId| index.classes.get(id).is_some_and(|c| self.sees(&c.path));
        if index.by_raw.get(&key).is_some_and(|all| all.iter().any(seen)) || index.special.get(&key).is_some_and(|all| all.iter().any(seen)) {
            return Some(Named::Type(match args {
                Some(args) => format!("{space}::{name}<{}>", self.completed(space, &key, args, depth).join(",")),
                None => format!("{space}::{name}"),
            }));
        }
        if let Some(all) = index.aliases.get(&key) {
            let all: Vec<NodeId> = all.iter().copied().filter(|id| self.alias_seen(*id)).collect();
            if !all.is_empty() {
                return self.aliased(&all, args, &Scope { path: space.to_owned(), env: Vec::new() }, depth).map(Named::Type);
            }
        }
        if self.members.enum_nodes.get(&key).is_some_and(|all| all.iter().any(|(_, f)| self.sees(f))) {
            return Some(Named::Type(format!("{space}::{name}")));
        }
        // (the `ID3v2` of `ID3v2::Tag::size() {…}` alone is no namespace of the file)
        if self.view.directives.namespaces.contains(&key) && (self.view.directives.declares_namespace(&key) || !self.view.directives.opens_inside(name) && !index.leaves.contains(name)) {
            return Some(Named::Namespace(format!("{space}::{name}")));
        }
        // (`inline namespace v2 { struct T; }`)
        let found: Vec<Named> = index.inline.get(&outer).into_iter().flatten().filter_map(|inner| self.declared(&format!("{space}::{inner}"), name, args, depth + 1)).collect();
        if found.is_empty() && depth < 12 {
            let written = self.view.directives.reexported(self.view.visible, &outer, name)?;
            let whole = match args {
                Some(args) => format!("{written}<{}>", args.join(",")),
                None => written,
            };
            return self.named(&whole, &Scope { path: space.to_owned(), env: Vec::new() }, depth + 1).map(Named::Type);
        }
        (found.len() == 1).then(|| found.into_iter().next()).flatten()
    }

    /// the arguments of a class template with the defaults of the ones not written; as they are when one is
    /// not known.
    pub fn completed(&self, space: &str, key: &str, args: &[String], depth: usize) -> Vec<String> {
        // (nothing to add for most classes)
        if !self.index().by_raw.get(key).into_iter().flatten().filter_map(|id| self.index().classes.get(id)).any(|c| c.params.len() > args.len()) {
            return args.to_vec();
        }
        self.at_view();
        let known = format!("{key}<{}>", args.join(","));
        if let Some(found) = self.index().filled.borrow().get(&known) {
            return found.clone();
        }
        self.index().filled.borrow_mut().insert(known.clone(), args.to_vec());
        let found = self.with_defaults(space, key, args, depth.min(2));
        self.index().filled.borrow_mut().insert(known, found.clone());
        found
    }

    fn with_defaults(&self, space: &str, key: &str, args: &[String], depth: usize) -> Vec<String> {
        let index = self.index();
        let seen: Vec<&ClassInfo> = index.by_raw.get(key).into_iter().flatten().filter_map(|id| index.classes.get(id)).filter(|c| self.sees(&c.path)).collect();
        let Some(class) = seen.first().filter(|c| args.len() < c.params.len() && !c.params.iter().any(|p| p.pack) && !args.iter().any(|a| a.ends_with("..."))) else { return args.to_vec() };
        if depth > 12 {
            return args.to_vec();
        }
        let mut out = args.to_vec();
        let mut scope = Scope { path: space.to_owned(), env: Vec::new() };
        for (i, p) in class.params.iter().enumerate() {
            if i >= out.len() {
                if p.default.is_empty() {
                    return args.to_vec();
                }
                let found = self.arguments(&p.default, &scope, depth + 1).into_iter().next().filter(|t| !t.contains('?'));
                // (`std::size_t Len = sizeof(double[2])`: a value that is always the same, though not read)
                let fixed = || (p.kind == Kind::Value && !p.default.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).any(|w| class.params.iter().any(|q| q.name == w)))
                    .then(|| format!("=value_{}", p.default.split_whitespace().collect::<String>().replace(|c: char| !(c.is_ascii_alphanumeric() || c == '_'), "_")));
                match found.or_else(fixed) {
                    Some(t) => out.push(t),
                    None => return args.to_vec(),
                }
            }
            if !p.name.is_empty() {
                scope.env.push((p.name.clone(), Arg::One(out[i].clone())));
            }
        }
        out
    }

    fn alias_seen(&self, id: NodeId) -> bool {
        self.graph.get_node(id).ok().and_then(|n| n.properties.get_string("path").map(|p| self.sees(p))).unwrap_or(false)
    }

    /// The type the aliases `all` (one name, perhaps one per configuration) stand for.
    fn aliased(&self, all: &[NodeId], args: Option<&[String]>, scope: &Scope, depth: usize) -> Option<String> {
        // among several, the one of the plain build
        let plain: Vec<NodeId>;
        let all = if all.len() > 1 {
            let other = |id: &NodeId| self.graph.get_node(*id).ok().and_then(|n| n.properties.get_string("cpp_conditions").map(|c| self.index().holds(c) == Some(false))).unwrap_or(false);
            plain = all.iter().copied().filter(|id| !other(id)).collect();
            if plain.is_empty() { all } else { &plain[..] }
        } else {
            all
        };
        let mut found: Option<String> = None;
        for id in all {
            let p = &self.graph.get_node(*id).ok()?.properties;
            let name = p.get_string("name")?;
            let leaf = name.rsplit("::").next().unwrap_or(name);
            let target = match p.get_string("cpp_alias_target") {
                Some(target) => target.to_owned(),
                None => super::alias_target(p.get_string("signature")?, leaf)?,
            };
            let params = parameters(p.get_string_list_compat("cpp_template_parameters"));
            let mut inner = scope.clone();
            inner.env = self.bind(&params, args.unwrap_or(&[]), scope, &Vec::new())?;
            if target.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).next() == Some(leaf) && !target.contains("::") {
                return None;
            }
            let one = self.canonical(&target, &inner, depth + 1)?;
            if found.as_ref().is_some_and(|f| *f != one) {
                return None;
            }
            found = Some(one);
        }
        found
    }

    /// The type `name` the class `path` or one of its bases declares. None: it declares none; Some(None): not known.
    fn nested(&self, path: &str, here: &Instance, name: &str, args: Option<&[String]>, depth: usize) -> Option<Option<String>> {
        if depth > 16 {
            return Some(None);
        }
        let index = self.index();
        let info = index.classes.get(&here.class)?;
        let raw = format!("{}::{name}", info.raw);
        if index.by_raw.get(&raw).is_some_and(|all| !all.is_empty()) || index.special.get(&raw).is_some_and(|all| !all.is_empty()) {
            return Some(Some(match args {
                Some(args) => format!("{path}::{name}<{}>", args.join(",")),
                None => format!("{path}::{name}"),
            }));
        }
        let own: Vec<NodeId> = index.member_types.get(&here.class).into_iter().flatten().filter(|(n, _)| n == name).map(|(_, id)| *id).collect();
        if !own.is_empty() {
            return Some(self.aliased(&own, args, &Scope { path: path.to_owned(), env: Vec::new() }, depth + 1));
        }
        if self.members.enum_nodes.contains_key(&bare_path(&format!("{path}::{name}"))) {
            return Some(Some(format!("{path}::{name}")));
        }
        for base in self.bases(path, depth + 1) {
            let Some(base) = base else { continue };
            if let Some(there) = self.instance(&base) {
                if let Some(found) = self.nested(&base, &there, name, args, depth + 1) {
                    return Some(found);
                }
            } else if base.starts_with("std::") {
                if let Some(found) = standard_type(&base, name) {
                    return Some(Some(found));
                }
            }
        }
        None
    }

    /// The bases of the class `path`, in the absolute form; None for one that is not known.
    pub fn bases(&self, path: &str, depth: usize) -> Vec<Option<String>> {
        if depth > 16 {
            return vec![None];
        }
        self.at_view();
        if let Some(found) = self.index().bases.borrow().get(path) {
            return found.to_vec();
        }
        // (a class that needs its own bases to be read)
        self.index().bases.borrow_mut().insert(path.to_owned(), Rc::new(vec![None]));
        let found = self.read_bases(path);
        self.index().bases.borrow_mut().insert(path.to_owned(), Rc::new(found.clone()));
        found
    }

    fn read_bases(&self, path: &str) -> Vec<Option<String>> {
        let Some(here) = self.instance(path) else { return vec![None] };
        let Some(info) = self.index().classes.get(&here.class) else { return vec![None] };
        // (a base is looked up around the class: its own members are not declared yet)
        let scope = Scope { path: parent_of(path), env: here.env.clone() };
        info.bases.iter().flat_map(|written| {
            self.arguments(written, &scope, 1).into_iter().map(|t| (!unsure(&t) || t.starts_with("::") || t.starts_with("std::")).then_some(t)).collect::<Vec<_>>()
        }).collect()
    }

    /// The member type `name` of the type `t`.
    fn member_type(&self, t: &str, name: &str, args: Option<&[String]>, depth: usize) -> Option<String> {
        let shape = parts(t)?;
        if shape.pointers > 0 {
            return None;
        }
        if let Some(here) = self.instance(&shape.base) {
            return self.nested(&shape.base, &here, name, args, depth + 1)?;
        }
        if shape.base.starts_with("::") {
            return None;
        }
        standard_type(&if shape.constant { format!("const {}", shape.base) } else { shape.base.clone() }, name)
    }

    /// `std::conditional_t<true, A, B>`, `std::remove_reference<T>`: the type a trait of the standard library gives; any other name of a
    /// library stands for itself.
    fn standard_trait(&self, name: &str, args: Option<&[String]>) -> Option<String> {
        let Some(args) = args else { return Some(name.to_owned()) };
        let whole = || format!("{name}<{}>", args.join(","));
        // `std::make_index_sequence<3>` is `std::index_sequence<0, 1, 2>`
        let count = match name {
            "std::make_index_sequence" => Some(args.first()?.strip_prefix('=')?.parse::<usize>().ok()?),
            "std::index_sequence_for" => Some(args.len()).filter(|_| !args.iter().any(|a| unsure(a) || a.ends_with("..."))),
            "std::make_integer_sequence" => return None,
            _ => None,
        };
        if matches!(name, "std::make_index_sequence" | "std::index_sequence_for") {
            return count.filter(|n| *n <= 64).map(|n| format!("std::index_sequence<{}>", (0..n).map(|i| format!("={i}")).collect::<Vec<_>>().join(",")));
        }
        let Some(leaf) = name.strip_prefix("std::").and_then(|n| n.strip_suffix("_t")) else { return Some(whole()) };
        Some(match trait_result(leaf, args) {
            Some(found) => found?,
            None => whole(),
        })
    }

    /// Whether the arguments `given` are of the form `patterns` (Some(false): surely not); binds the parameters met. `exact`: a
    /// specialization, whose arguments are the very types; otherwise a function's parameters, that take conversions.
    #[allow(clippy::too_many_arguments)]
    pub fn unify_all(&self, patterns: &[String], given: &[String], params: &[Param], env: &mut Env, scope: &Scope, exact: bool, depth: usize) -> Option<bool> {
        let mut sure = true;
        let mut at = 0;
        for pattern in patterns {
            if let Some(inner) = pattern.strip_suffix("...") {
                let mut packs: Vec<(String, Vec<String>)> = Vec::new();
                for arg in &given[at.min(given.len())..] {
                    let mut one = env.clone();
                    let before = one.len();
                    match self.unify(inner.trim(), arg, params, &mut one, scope, exact, depth + 1) {
                        Some(true) => {}
                        Some(false) => return Some(false),
                        None => sure = false,
                    }
                    for (name, bound) in one.drain(before..) {
                        let Arg::One(t) = bound else { continue };
                        match packs.iter_mut().find(|(n, _)| *n == name) {
                            Some((_, all)) => all.push(t),
                            None => packs.push((name, vec![t])),
                        }
                    }
                }
                if packs.is_empty() {
                    packs.extend(params.iter().filter(|p| p.pack && inner.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).any(|w| w == p.name)).map(|p| (p.name.clone(), Vec::new())));
                }
                env.extend(packs.into_iter().map(|(n, all)| (n, Arg::Pack(all))));
                at = given.len();
                continue;
            }
            let Some(arg) = given.get(at) else { return Some(false) };
            at += 1;
            if arg == "?" {
                sure = false;
                continue;
            }
            match self.unify(pattern, arg, params, env, scope, exact, depth + 1) {
                Some(true) => {}
                Some(false) => return Some(false),
                None => sure = false,
            }
        }
        if at < given.len() {
            return Some(false);
        }
        sure.then_some(true)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn unify(&self, pattern: &str, arg: &str, params: &[Param], env: &mut Env, scope: &Scope, exact: bool, depth: usize) -> Option<bool> {
        if depth > 16 {
            return None;
        }
        let param = |name: &str| params.iter().find(|p| p.name == name && !name.is_empty());
        let bind = |env: &mut Env, name: &str, t: String| -> Option<bool> {
            match lookup(env, name) {
                Some(Arg::One(before)) => {
                    if *before == t {
                        Some(true)
                    } else if unsure(before) || unsure(&t) {
                        None
                    } else {
                        Some(false)
                    }
                }
                Some(_) => None,
                None => {
                    env.push((name.to_owned(), Arg::One(t)));
                    Some(true)
                }
            }
        };
        if let Some(value) = arg.strip_prefix('=') {
            if let Some(p) = param(pattern.trim()) {
                return if p.kind == Kind::Type { Some(false) } else { bind(env, &p.name, arg.to_owned()) };
            }
            let written = self.argument(pattern, &Scope { path: scope.path.clone(), env: env.clone() }, depth);
            if written == "?" {
                return None;
            }
            // (`true` and `1`)
            let same = |v: &str| match v { "true" => "1".to_owned(), "false" => "0".to_owned(), v => v.to_owned() };
            return Some(written.strip_prefix('=').map(same) == Some(same(value)));
        }
        if literal(pattern).is_some() {
            return if unsure(arg) { None } else { Some(false) };
        }
        let of = parts(pattern)?;
        let given = parts(arg).filter(|_| !arg.ends_with(')')).unwrap_or(Parts { constant: false, base: arg.to_owned(), pointers: 0, reference: "" });
        if exact && of.reference != given.reference && !(of.reference.is_empty() && param(&of.base).is_some()) {
            return Some(false);
        }
        if let Some(p) = param(&of.base) {
            if p.kind == Kind::Value {
                return Some(false);
            }
            if given.pointers < of.pointers {
                return if unsure(&given.base) && given.pointers == 0 { None } else { Some(false) };
            }
            // `const T`: the argument must be `const`; `T*` takes `const X*` with `T = const X`
            let pointers = given.pointers - of.pointers;
            if of.constant && !given.constant && pointers == 0 && exact {
                return Some(false);
            }
            let left = Parts { constant: given.constant && !(of.constant && pointers == 0), base: given.base, pointers, reference: if of.reference.is_empty() && exact { given.reference } else { "" } };
            return bind(env, &of.base, left.text());
        }
        let path = segments(&of.base);
        let (_, args) = path.last()?;
        // a type nested in what depends on a parameter deduces nothing (`typename T::value_type`)
        if path.len() > 1 && path[..path.len() - 1].iter().any(|(n, a)| param(n).is_some() || a.as_ref().is_some_and(|a| a.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).any(|w| param(w).is_some()))) {
            return if exact { None } else { Some(true) };
        }
        let depends = |text: &str| text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).any(|w| param(w).is_some());
        if let Some(written) = args.as_ref().filter(|_| depends(&of.base)) {
            let name = joined(&[&path[..path.len() - 1], &[(path[path.len() - 1].0.clone(), None)]].concat());
            let name = if of.base.starts_with("::") { name } else { name.trim_start_matches("::").to_owned() };
            // `C<T>` with `C` a template parameter
            let template = param(&name).map(|p| p.name.clone());
            // (an alias of a template, `format_string<T...>`, deduces nothing: not known)
            let wanted = if template.is_some() { None } else { Some(self.template_name(&name, scope, depth)?) };
            if given.pointers != of.pointers {
                return if unsure(&given.base) && given.pointers < of.pointers { None } else { Some(false) };
            }
            if exact && of.constant != given.constant {
                return Some(false);
            }
            let mut seen = HashSet::new();
            let mut pending = vec![given.base.clone()];
            let mut open = unsure(&given.base) && !given.base.contains('<');
            while let Some(t) = pending.pop() {
                if !seen.insert(t.clone()) || seen.len() > 32 {
                    continue;
                }
                let mut around = segments(&t);
                let Some((last, Some(own))) = around.pop() else {
                    if !exact && t.starts_with("::") {
                        for base in self.bases(&t, depth + 1) {
                            match base { Some(b) => pending.push(b), None => open = true }
                        }
                    }
                    continue;
                };
                around.push((last, None));
                let plain = joined(&around);
                let plain = if t.starts_with("::") { plain } else { plain.trim_start_matches("::").to_owned() };
                if wanted.as_ref().is_none_or(|w| *w == plain) {
                    if let Some(name) = &template {
                        if bind(env, name, plain) == Some(false) {
                            return Some(false);
                        }
                    }
                    let mut own = split_top(&own, ',');
                    let patterns = split_top(written, ',');
                    // (the arguments a default gives are not written in the pattern: `std::vector<T>`)
                    if !patterns.iter().any(|p| p.ends_with("...")) && own.len() > patterns.len() {
                        own.truncate(patterns.len());
                    }
                    // (`Bits<>`: a default written on another declaration of the template)
                    if own.len() < patterns.len() && !patterns.iter().any(|p| p.ends_with("...")) {
                        return None;
                    }
                    return self.unify_all(&patterns, &own, params, env, scope, true, depth + 1);
                }
                if !exact && t.starts_with("::") {
                    for base in self.bases(&t, depth + 1) {
                        match base { Some(b) => pending.push(b), None => open = true }
                    }
                }
            }
            return if open { None } else { Some(false) };
        }
        if !exact {
            // a parameter that names none of the template: the conversions decide
            return Some(true);
        }
        let mut inner = scope.clone();
        inner.env.extend(env.iter().cloned());
        let whole = self.canonical(pattern, &inner, depth + 1)?;
        if whole == arg {
            return Some(true);
        }
        if unsure(&whole) || unsure(arg) { None } else { Some(false) }
    }

    /// A condition on types written with the traits of the standard library.
    pub fn condition(&self, text: &str, scope: &Scope, depth: usize) -> Option<bool> {
        self.library_condition(text, scope, depth).or_else(|| {
            // (a trait of the library was just asked)
            let asked = text.trim().starts_with("std::") && !text.contains([' ', '!']) && !text.ends_with("::value");
            (depth == 0 && !asked).then(|| self.constant(text, scope, 0)).flatten().map(|v| v != 0)
        })
    }

    /// The conditions whose value the traits and the concepts of the standard library say.
    pub fn library_condition(&self, text: &str, scope: &Scope, depth: usize) -> Option<bool> {
        let text = text.trim();
        if depth > 6 {
            return None;
        }
        for (op, any) in [("||", true), ("&&", false)] {
            let (mut level, mut from, mut sides) = (0i32, 0usize, Vec::new());
            let bytes = text.as_bytes();
            for i in 0..bytes.len() {
                match bytes[i] {
                    b'<' | b'(' => level += 1,
                    b'>' | b')' => level -= 1,
                    _ if level == 0 && text[i..].starts_with(op) && i >= from => {
                        sides.push(&text[from..i]);
                        from = i + 2;
                    }
                    _ => {}
                }
            }
            if !sides.is_empty() {
                sides.push(&text[from..]);
                let all: Vec<Option<bool>> = sides.iter().map(|s| self.condition(s, scope, depth + 1)).collect();
                return if all.contains(&Some(any)) { Some(any) } else if all.contains(&None) { None } else { Some(!any) };
            }
        }
        if let Some(rest) = text.strip_prefix('!').or_else(|| text.strip_prefix("not ")) {
            return self.condition(rest, scope, depth + 1).map(|b| !b);
        }
        // `has_value`: a constant of the class
        if !text.is_empty() && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            let mut level = scope.path.clone();
            while !level.is_empty() {
                if let Some(here) = self.instance(&level) {
                    if let Some(field) = self.index().fields.get(&here.class).into_iter().flatten().find(|f| f.fixed && f.name == text) {
                        return self.condition(field.value.as_deref()?, &Scope { path: level, env: Vec::new() }, depth + 1);
                    }
                }
                level = parent_of(&level);
            }
            return None;
        }
        if let Some(inner) = text.strip_prefix('(').and_then(|t| t.strip_suffix(')')) {
            return self.condition(inner, scope, depth + 1);
        }
        let trait_of = text.trim_start_matches("std::");
        let open = trait_of.find('<')?;
        let name = trait_of[..open].trim_end_matches("_v");
        let args = self.arguments(balanced(&trait_of[open..])?, scope, 0);
        if !text.starts_with("std::") {
            return None;
        }
        if name == "is_array" {
            let arg = args.first()?;
            return if arg.ends_with(']') { Some(true) } else if unsure(arg) { None } else { Some(false) };
        }
        if args.iter().any(|a| unsure(a)) {
            return None;
        }
        let shape = parts(args.first()?)?;
        let enumeration = self.members.enum_nodes.contains_key(&bare_path(&shape.base)) && shape.base.starts_with("::");
        let number = shape.pointers == 0 && shape.reference.is_empty() && built_in(&shape.base).is_some();
        let floating = number && matches!(shape.base.as_str(), "float" | "double" | "long double");
        let integral = number && !floating && !matches!(shape.base.as_str(), "void" | "nullptr_t" | "std::byte");
        let class = shape.pointers == 0 && shape.reference.is_empty() && !number && !enumeration;
        Some(match name {
            "is_integral" => integral,
            "is_floating_point" => floating,
            "is_arithmetic" => integral || floating,
            "is_empty" if number || enumeration || shape.pointers > 0 => false,
            "is_empty" => {
                // (a class with a data member)
                let here = self.instance(&shape.base)?;
                let class = self.index().classes.get(&here.class).filter(|c| c.known)?;
                let member = self.index().fields.get(&here.class).into_iter().flatten().any(|f| !f.fixed);
                if member { false } else if class.bases.is_empty() && class.usings.is_empty() { !self.has_virtual(here.class)? } else { return None }
            }
            "is_enum" => enumeration,
            "is_const" => shape.constant && shape.pointers == 0 && shape.reference.is_empty(),
            "is_volatile" => false,
            "is_reference" => !shape.reference.is_empty(),
            "is_lvalue_reference" => shape.reference == "&",
            "is_rvalue_reference" => shape.reference == "&&",
            "is_null_pointer" => shape.base == "nullptr_t" && shape.pointers == 0,
            "is_function" => args.first()?.ends_with(')') && !args.first()?.contains("(*"),
            "is_object" => shape.reference.is_empty() && !args.first()?.ends_with(')') && (shape.base != "void" || shape.pointers > 0),
            "is_scalar" => (number && shape.base != "void") || enumeration || shape.pointers > 0 && shape.reference.is_empty(),
            "is_fundamental" => number,
            "is_convertible" | "convertible_to" => {
                let to = parts(args.get(1)?)?;
                let arithmetic = |p: &Parts| p.pointers == 0 && built_in(&p.base).is_some() && !matches!(p.base.as_str(), "void" | "nullptr_t" | "std::byte");
                if shape.base == to.base && shape.pointers == to.pointers && to.reference.is_empty() && (shape.pointers == 0 || !shape.constant || to.constant) || arithmetic(&shape) && arithmetic(&to) && to.reference.is_empty() {
                    true
                } else if to.base == "std::string" && to.pointers == 0 && shape.base == "char" && shape.pointers == 1 || to.base == "bool" && to.pointers == 0 && shape.pointers > 0 {
                    true
                } else if arithmetic(&shape) && (to.pointers > 0 || matches!(to.base.as_str(), "std::string" | "std::string_view")) && to.reference.is_empty() || shape.base.starts_with("std::") && arithmetic(&to) && !shape.base.contains("integral_constant") && !shape.base.contains("reference_wrapper") && !shape.base.contains("atomic") {
                    false
                } else if arithmetic(&to) && class && shape.base.starts_with("::") {
                    // (a class that converts to nothing)
                    let here = self.instance(&shape.base)?;
                    self.index().classes.get(&here.class).filter(|c| c.known && c.bases.is_empty() && !c.names.iter().any(|n| n.starts_with("operator")))?;
                    let converts = self.index().functions.get(&here.class).into_iter().flatten().any(|f| self.function_name(*f).is_none_or(|n| n.strip_prefix("operator").is_some_and(|t| t.starts_with(' '))));
                    if converts { return None }
                    false
                } else {
                    return None;
                }
            }
            "is_pointer" => shape.pointers > 0,
            "is_class" => class,
            "same_as" | "is_same" => {
                let (a, b) = (args.first()?, args.get(1)?);
                // (`std::uint64_t` is `unsigned long` or `unsigned long long`)
                let fixed = |t: &str| matches!(t, "int64_t" | "uint64_t");
                if a != b && (fixed(a) && b.contains("long") || fixed(b) && a.contains("long")) {
                    return None;
                }
                a == b
            }
            // (a number is no iterator and no range)
            _ if (name.ends_with("_iterator") || name.starts_with("ranges::")) && (number || enumeration) => false,
            "integral" => integral,
            "floating_point" => floating,
            "unsigned_integral" => integral && (shape.base.starts_with("unsigned") || shape.base.starts_with("uint") || shape.base == "bool"),
            "signed_integral" => integral && !(shape.base.starts_with("unsigned") || shape.base.starts_with("uint") || shape.base == "bool"),
            "is_void" => shape.base == "void" && shape.pointers == 0,
            "is_unsigned" => integral && (shape.base.starts_with("unsigned") || shape.base.starts_with("uint") || shape.base == "bool"),
            "is_signed" => floating || integral && !(shape.base.starts_with("unsigned") || shape.base.starts_with("uint") || shape.base == "bool"),
            "is_base_of" => {
                let to = parts(args.get(1)?)?;
                shape.base == to.base || self.derives(&to.base, &shape.base, 0)
            }
            _ => return None,
        })
    }

    /// The absolute name of a template written without its arguments.
    fn template_name(&self, name: &str, scope: &Scope, depth: usize) -> Option<String> {
        let found = self.named(name, scope, depth + 1).or_else(|| Some(self.argument(name, scope, depth + 1)).filter(|t| t != "?"))?;
        let mut around = segments(&found);
        let last = around.last_mut()?;
        // (an alias of a template: what it stands for deduces nothing)
        if segments(name).last().is_none_or(|(leaf, _)| *leaf != last.0) {
            return None;
        }
        last.1 = None;
        let plain = joined(&around);
        if self.is_alias_template(&plain) {
            return None;
        }
        Some(if found.starts_with("::") { plain } else { plain.trim_start_matches("::").to_owned() })
    }

    /// The classes that declare the member `name` for an object of the class `path`: itself, or the bases it is found in. Err: not
    /// known, or two unrelated bases declare it.
    pub fn declaring(&self, path: &str, name: &str, depth: usize) -> Result<Vec<String>, ()> {
        // (googletest may be in the repository, its macros not read)
        if bare_path(path) == "testing::Test" {
            return if TEST_MEMBERS.contains(&name) { Err(()) } else { Ok(Vec::new()) };
        }
        let here = self.instance(path).ok_or(())?;
        let info = self.index().classes.get(&here.class).ok_or(())?;
        if depth > 24 {
            return Err(());
        }
        // `using A::open; using B::open;`, `using Fs::operator()...;`
        let mut found: Vec<String> = Vec::new();
        let mut brought = false;
        for using in &info.usings {
            let Some((of, leaf)) = using.trim_end_matches("...").trim().rsplit_once("::") else { continue };
            if leaf.split_whitespace().collect::<String>() != name {
                continue;
            }
            brought = true;
            let scope = Scope { path: path.to_owned(), env: here.env.clone() };
            let of = of.trim().trim_start_matches("typename ").to_owned();
            for base in self.arguments(&if using.ends_with("...") { format!("{of}...") } else { of }, &scope, depth) {
                found.extend(self.declaring(&base, name, depth + 1)?);
            }
        }
        let own = if name.starts_with("operator") {
            self.index().functions.get(&here.class).into_iter().flatten().any(|f| self.function_name(*f).as_deref() == Some(name))
        } else {
            info.names.contains(name) && !(brought && !self.index().functions.get(&here.class).into_iter().flatten().any(|f| self.function_name(*f).as_deref() == Some(name)))
        };
        if own {
            found.push(path.to_owned());
        }
        if own || brought {
            found.sort();
            found.dedup();
            return Ok(found);
        }
        if !info.known {
            return Err(());
        }
        // (what one base gives, by its own using-declarations, is one set of overloads)
        let mut groups: Vec<Vec<String>> = Vec::new();
        for base in self.bases(path, depth + 1) {
            let Some(base) = base else { return Err(()) };
            if base.starts_with("::") {
                let there = self.declaring(&base, name, depth + 1)?;
                if !there.is_empty() && !groups.contains(&there) {
                    groups.push(there);
                }
            } else {
                // (a class of a library known not to have the name)
                if base == "testing::Test" && !TEST_MEMBERS.contains(&name) {
                    continue;
                }
                let library = base.starts_with("std::") || base.starts_with('Q');
                if !library || name.starts_with("operator") || crate::watcher::type_flow::foreign_member(&base, name) {
                    return Err(());
                }
            }
        }
        if let [one] = &groups[..] {
            return Ok(one.clone());
        }
        found.extend(groups.into_iter().flatten());
        found.sort();
        found.dedup();
        if found.len() > 1 {
            // a virtual base: the class that redefines the member hides it
            let hidden: Vec<String> = found.iter().filter(|a| found.iter().any(|b| *a != b && self.derives(b, a, depth + 1))).cloned().collect();
            found.retain(|t| !hidden.contains(t));
            if found.len() > 1 {
                return Err(());
            }
        }
        Ok(found)
    }

    pub fn derives(&self, from: &str, to: &str, depth: usize) -> bool {
        depth < 24 && self.bases(from, depth + 1).into_iter().flatten().any(|b| b == to || b.starts_with("::") && self.derives(&b, to, depth + 1))
    }

    /// The name of a function without its class and namespace, as called (`operator->`, `open`).
    pub fn function_name(&self, id: NodeId) -> Option<String> {
        let n = self.graph.get_node(id).ok()?;
        let name: String = n.properties.get_string("name")?.split_whitespace().collect::<Vec<_>>().join(" ");
        if let Some(at) = name.find("operator").filter(|at| *at == 0 || name[..*at].ends_with("::")) {
            let rest = &name[at + "operator".len()..];
            return Some(if rest.trim_start().starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') { name[at..].to_owned() } else { format!("operator{}", rest.split_whitespace().collect::<String>()) });
        }
        Some(plain_name(&name).rsplit("::").next()?.to_owned())
    }
}

/// The text between the first `<` of `text` and its `>`.
pub(super) fn balanced(text: &str) -> Option<&str> {
    let mut depth = 0i32;
    for (i, c) in text.char_indices() {
        match c {
            '<' => depth += 1,
            '>' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&text[1..i]);
                }
            }
            _ => {}
        }
    }
    None
}

/// The scopes from `path` outwards, without arguments: `a::b`, `a`, ``.
pub(super) fn levels_of(path: &str) -> Vec<String> {
    super::levels(&bare_path(path))
}

/// `remove_reference<T>::type` for the trait `leaf`; Some(None): the source does not say; None: no trait of this table.
fn trait_result(leaf: &str, args: &[String]) -> Option<Option<String>> {
    let shape = || parts(args.first()?);
    let with = |f: &dyn Fn(&mut Parts)| shape().map(|mut p| { f(&mut p); p.text() });
    Some(match leaf {
        "remove_reference" => with(&|p| p.reference = ""),
        "remove_const" | "remove_cv" => with(&|p| if p.pointers == 0 && p.reference.is_empty() { p.constant = false }),
        "remove_cvref" | "decay" | "unwrap_ref_decay" => with(&|p| { p.reference = ""; if p.pointers == 0 { p.constant = false } }),
        "remove_pointer" => with(&|p| p.pointers = p.pointers.saturating_sub(1)),
        "add_const" | "add_cv" => with(&|p| if p.pointers == 0 && p.reference.is_empty() { p.constant = true }),
        "add_pointer" => with(&|p| { p.reference = ""; p.pointers += 1 }),
        "add_lvalue_reference" => with(&|p| p.reference = "&"),
        "add_rvalue_reference" => with(&|p| if p.reference.is_empty() { p.reference = "&&" }),
        "remove_extent" | "remove_all_extents" => args.first().map(|a| a.trim_end_matches("[]").to_owned()),
        "type_identity" => args.first().cloned(),
        "enable_if" => Some(args.get(1).cloned().unwrap_or_else(|| "void".to_owned())),
        "conditional" => match (args.first().map(String::as_str), args.len()) {
            (Some("=true"), 3) => Some(args[1].clone()),
            (Some("=false"), 3) => Some(args[2].clone()),
            // (either, when both are one type)
            (_, 3) if args[1] == args[2] => Some(args[1].clone()),
            _ => None,
        },
        "common_type" if args.iter().all(|a| *a == args[0]) => args.first().cloned(),
        "underlying_type" | "invoke_result" | "result_of" | "common_type" | "make_unsigned" | "make_signed" => None,
        _ => return None,
    })
}

/// a concept of the standard library, as written before a template parameter.
pub(super) fn library_concept(written: &str) -> bool {
    const CONCEPTS: [&str; 34] = ["integral", "signed_integral", "unsigned_integral", "floating_point", "same_as", "derived_from", "convertible_to", "common_with", "common_reference_with",
        "assignable_from", "swappable", "destructible", "constructible_from", "default_initializable", "move_constructible", "copy_constructible", "equality_comparable",
        "equality_comparable_with", "totally_ordered", "totally_ordered_with", "movable", "copyable", "semiregular", "regular", "invocable", "regular_invocable", "predicate", "relation",
        "input_iterator", "forward_iterator", "bidirectional_iterator", "random_access_iterator", "input_or_output_iterator", "indirectly_readable"];
    let name = written.trim().trim_start_matches("::");
    let name = name.split('<').next().unwrap_or(name);
    name.strip_prefix("std::").is_some_and(|leaf| CONCEPTS.contains(&leaf) || leaf.strip_prefix("ranges::").is_some_and(|r| r.ends_with("range") || r == "view"))
}

/// The members a fixture has from `testing::Test`.
const TEST_MEMBERS: [&str; 13] = ["HasFailure", "HasFatalFailure", "HasNonfatalFailure", "IsSkipped", "RecordProperty", "SetUp", "TearDown", "SetUpTestSuite", "TearDownTestSuite",
    "SetUpTestCase", "TearDownTestCase", "TestBody", "Test"];

/// The names of the standard library written without `std::` after `using namespace std;`.
const STANDARD_NAMES: [&str; 40] = ["string", "string_view", "vector", "map", "set", "unordered_map", "unordered_set", "multimap", "multiset", "unordered_multimap", "deque", "list", "array",
    "pair", "tuple", "optional", "variant", "function", "unique_ptr", "shared_ptr", "weak_ptr", "initializer_list", "queue", "stack", "priority_queue", "bitset", "span", "atomic", "thread", "mutex",
    "ostream", "istream", "ifstream", "ofstream", "stringstream", "ostringstream", "istringstream", "exception", "runtime_error", "wstring"];

const SEQUENCES: [&str; 14] = ["std::vector", "std::deque", "std::list", "std::forward_list", "std::array", "std::span", "std::set", "std::multiset", "std::unordered_set",
    "std::unordered_multiset", "std::initializer_list", "std::queue", "std::stack", "std::priority_queue"];
const MAPS: [&str; 7] = ["std::map", "std::multimap", "std::unordered_map", "std::unordered_multimap", "absl::flat_hash_map", "absl::node_hash_map", "absl::btree_map"];

/// (the name of a library type, its arguments)
pub(super) fn library_parts(t: &str) -> Option<(String, Vec<String>)> {
    let mut around = segments(t);
    let (last, args) = around.pop()?;
    around.push((last, None));
    Some((joined(&around).trim_start_matches("::").to_owned(), split_top(&args?, ',')))
}

/// The element of a container of the standard library: what `*begin()` is.
pub(super) fn standard_element(t: &str) -> Option<String> {
    let shape = parts(t)?;
    if shape.pointers > 0 {
        return None;
    }
    let (name, args) = library_parts(&shape.base)?;
    let constant = |t: &str| match parts(t) {
        Some(mut p) if shape.constant && p.pointers == 0 && name != "std::span" => { p.constant = true; p.text() }
        _ => t.to_owned(),
    };
    // what a view gives is not made `const` by the view
    if name == "std::__view" {
        return args.first().cloned();
    }
    if SEQUENCES.contains(&name.as_str()) || matches!(name.as_str(), "QList" | "QVector" | "QSet" | "absl::flat_hash_set" | "absl::InlinedVector" | "google::protobuf::RepeatedPtrField" | "google::protobuf::RepeatedField") {
        let set = name.contains("set");
        return args.first().map(|a| if set { parts(a).map(|mut p| { p.constant |= p.pointers == 0; p.text() }).unwrap_or_else(|| a.clone()) } else { constant(a) });
    }
    if MAPS.contains(&name.as_str()) {
        let pair = format!("std::pair<{},{}>", args.first()?, args.get(1)?);
        return Some(if shape.constant { format!("const {pair}") } else { pair });
    }
    if matches!(name.as_str(), "QMap" | "QHash") {
        return args.get(1).map(|a| constant(a));
    }
    None
}

/// `std::vector<T>::iterator`, `std::map<K, V>::value_type`: a member type of a library class.
fn standard_type(t: &str, name: &str) -> Option<String> {
    let shape = parts(t)?;
    if let Some(leaf) = shape.base.strip_prefix("std::").filter(|_| name == "type") {
        let (leaf, args) = library_parts(&format!("std::{leaf}"))?;
        return trait_result(leaf.strip_prefix("std::")?, &args)?;
    }
    if matches!(shape.base.as_str(), "std::string" | "std::string_view") || shape.base.starts_with("std::basic_string") {
        return match name {
            "value_type" | "char_type" => Some("char".to_owned()),
            "size_type" | "difference_type" => Some("uint64_t".to_owned()),
            _ => None,
        };
    }
    let (base, args) = library_parts(&shape.base)?;
    let plain = Parts { constant: false, ..shape.clone() }.text();
    match (base.as_str(), name) {
        ("std::unique_ptr" | "std::shared_ptr" | "std::weak_ptr" | "std::optional", "element_type" | "value_type") => return args.first().cloned(),
        ("std::unique_ptr", "pointer") => return args.first().map(|a| format!("{a}*")),
        ("std::pair", "first_type") => return args.first().cloned(),
        ("std::pair", "second_type") => return args.get(1).cloned(),
        ("std::function", "result_type") => return args.first().and_then(|a| a.split('(').next().map(str::to_owned)),
        ("std::allocator_traits" | "std::iterator_traits", _) => {
            let of = args.first()?;
            let element = iterator_element(of).or_else(|| of.strip_suffix('*').map(str::to_owned))?;
            return match name {
                "value_type" | "reference" => Some(element),
                "pointer" => Some(format!("{element}*")),
                _ => None,
            };
        }
        _ => {}
    }
    let element = standard_element(&plain)?;
    let map = element.starts_with("std::pair<") && MAPS.contains(&base.as_str());
    Some(match name {
        "iterator" | "reverse_iterator" | "local_iterator" => format!("std::__iterator<{plain}>"),
        "const_iterator" | "const_reverse_iterator" | "const_local_iterator" => format!("std::__iterator<const {plain}>"),
        "value_type" | "reference" => element,
        "const_reference" => format!("const {element}"),
        "pointer" => format!("{element}*"),
        "const_pointer" => format!("const {element}*"),
        "key_type" => args.first()?.clone(),
        "mapped_type" if map => args.get(1)?.clone(),
        "size_type" => "uint64_t".to_owned(),
        "difference_type" => "int64_t".to_owned(),
        _ => return None,
    })
}

/// What an iterator of the standard library reaches.
pub(super) fn iterator_element(t: &str) -> Option<String> {
    let shape = parts(t)?;
    if shape.pointers > 0 {
        return None;
    }
    let (name, args) = library_parts(&shape.base)?;
    (name == "std::__iterator").then(|| standard_element(args.first()?)).flatten()
}
