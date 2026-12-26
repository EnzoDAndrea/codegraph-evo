// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! the types of the code `protoc` generates,
//! read from the `.proto` files of the repository when the generated code is not in it.
//!
//! They only type receivers and arguments: no node of the graph is created, a call of a generated function stays outside
//! the repository.
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

const MAX_FILE_BYTES: u64 = crate::indexer::MAX_SOURCE_BYTES;
const MAX_DIRECTORIES: usize = 200_000;

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct ProtoFile {
    /// the name other files import it by, as far as known: its path below the root of the walk
    pub path: String,
    pub package: String,
    pub options: HashMap<String, String>,
    pub imports: Vec<String>,
    pub messages: Vec<Message>,
    pub enums: Vec<Enum>,
    pub services: Vec<Service>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Message {
    pub name: String,
    pub fields: Vec<Field>,
    pub oneofs: Vec<String>,
    pub messages: Vec<Message>,
    pub enums: Vec<Enum>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Label {
    Single,
    Repeated,
    /// `map<K, V>`: the key type
    Map(String),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Field {
    pub name: String,
    pub label: Label,
    /// as written: a scalar, or the name of a message or enumeration
    pub ty: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Enum {
    pub name: String,
    pub values: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Service {
    pub name: String,
    pub methods: Vec<Method>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Method {
    pub name: String,
    pub input: String,
    pub output: String,
    pub client_stream: bool,
    pub server_stream: bool,
}

struct Tokens {
    all: Vec<String>,
    at: usize,
}

impl Tokens {
    fn new(source: &str) -> Self {
        let chars: Vec<char> = source.chars().collect();
        let (mut all, mut i) = (Vec::new(), 0);
        while i < chars.len() {
            let c = chars[i];
            if c == '/' && chars.get(i + 1) == Some(&'/') {
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
            } else if c == '/' && chars.get(i + 1) == Some(&'*') {
                i += 2;
                while i < chars.len() && !(chars[i] == '*' && chars.get(i + 1) == Some(&'/')) {
                    i += 1;
                }
                i += 2;
            } else if c == '"' || c == '\'' {
                let mut text = String::from('"');
                i += 1;
                while i < chars.len() && chars[i] != c {
                    if chars[i] == '\\' {
                        i += 1;
                    }
                    text.extend(chars.get(i));
                    i += 1;
                }
                i += 1;
                all.push(text);
            } else if c.is_alphanumeric() || c == '_' || c == '.' {
                let from = i;
                while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_' || chars[i] == '.') {
                    i += 1;
                }
                all.push(chars[from..i].iter().collect());
            } else {
                if !c.is_whitespace() {
                    all.push(c.to_string());
                }
                i += 1;
            }
        }
        Tokens { all, at: 0 }
    }

    fn peek(&self) -> &str {
        self.all.get(self.at).map_or("", String::as_str)
    }

    fn next(&mut self) -> String {
        let token = self.peek().to_owned();
        self.at += 1;
        token
    }

    fn take(&mut self, token: &str) -> bool {
        let found = self.peek() == token;
        self.at += usize::from(found);
        found
    }

    fn done(&self) -> bool {
        self.at >= self.all.len()
    }

    /// Past the end of the statement: its `;`, or the `}` of its block.
    fn skip(&mut self) {
        let mut depth = 0i32;
        while !self.done() {
            match self.next().as_str() {
                "{" | "[" | "(" => depth += 1,
                "}" => {
                    depth -= 1;
                    if depth <= 0 {
                        return;
                    }
                }
                "]" | ")" => depth -= 1,
                ";" if depth <= 0 => return,
                _ => {}
            }
        }
    }
}

fn identifier(token: &str) -> bool {
    token.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') && !token.contains('.')
}

impl ProtoFile {
    pub(crate) fn parse(path: &str, source: &str) -> Self {
        let mut file = ProtoFile { path: path.to_owned(), ..Self::default() };
        let mut t = Tokens::new(source);
        while !t.done() {
            match t.next().as_str() {
                "package" => {
                    file.package = t.next();
                    t.skip();
                }
                "import" => {
                    let _ = t.take("public") || t.take("weak");
                    if let Some(name) = t.next().strip_prefix('"') {
                        file.imports.push(name.to_owned());
                    }
                    t.skip();
                }
                "option" => {
                    let name = t.next();
                    if t.take("=") {
                        file.options.insert(name, t.next().trim_start_matches('"').to_owned());
                    }
                    t.skip();
                }
                "message" => file.messages.extend(message(&mut t)),
                "enum" => file.enums.extend(enumeration(&mut t)),
                "service" => file.services.extend(service(&mut t)),
                ";" => {}
                _ => t.skip(),
            }
        }
        file
    }
}

fn message(t: &mut Tokens) -> Option<Message> {
    let mut out = Message { name: t.next(), ..Message::default() };
    if !identifier(&out.name) || !t.take("{") {
        t.skip();
        return None;
    }
    while !t.done() && !t.take("}") {
        match t.peek() {
            "message" if t.all.get(t.at + 2).is_some_and(|x| x == "{") => {
                t.next();
                out.messages.extend(message(t));
            }
            "enum" if t.all.get(t.at + 2).is_some_and(|x| x == "{") => {
                t.next();
                out.enums.extend(enumeration(t));
            }
            "oneof" if t.all.get(t.at + 2).is_some_and(|x| x == "{") => {
                t.next();
                out.oneofs.push(t.next());
                t.next();
                while !t.done() && !t.take("}") {
                    if t.peek() == "option" {
                        t.skip();
                    } else {
                        out.fields.extend(field(t));
                    }
                }
            }
            "option" | "reserved" | "extensions" | "extend" => t.skip(),
            ";" => {
                t.next();
            }
            _ => out.fields.extend(field(t)),
        }
    }
    Some(out)
}

/// `[optional|required|repeated] type name = 1 [options];`, `map<K, V> name = 1;`
fn field(t: &mut Tokens) -> Option<Field> {
    let mut label = Label::Single;
    if matches!(t.peek(), "optional" | "required" | "repeated") && t.all.get(t.at + 2).is_some_and(|x| x != "=") {
        if t.next() == "repeated" {
            label = Label::Repeated;
        }
    }
    let mut ty = t.next();
    if ty == "map" && t.take("<") {
        label = Label::Map(t.next());
        t.take(",");
        ty = t.next();
        t.take(">");
    }
    let name = t.next();
    let field = (ty != "group" && identifier(&name) && t.peek() == "=").then(|| Field { name, label, ty });
    t.skip();
    field
}

fn enumeration(t: &mut Tokens) -> Option<Enum> {
    let mut out = Enum { name: t.next(), ..Enum::default() };
    if !identifier(&out.name) || !t.take("{") {
        t.skip();
        return None;
    }
    while !t.done() && !t.take("}") {
        if !matches!(t.peek(), "option" | "reserved" | ";") && t.all.get(t.at + 1).is_some_and(|x| x == "=") {
            let value = t.next();
            out.values.push(value);
        }
        t.skip();
    }
    Some(out)
}

fn service(t: &mut Tokens) -> Option<Service> {
    let mut out = Service { name: t.next(), ..Service::default() };
    if !identifier(&out.name) || !t.take("{") {
        t.skip();
        return None;
    }
    let side = |t: &mut Tokens| {
        t.take("(");
        let stream = t.peek() == "stream" && t.all.get(t.at + 1).is_some_and(|x| x != ")") && t.take("stream");
        let ty = t.next();
        t.take(")");
        (ty, stream)
    };
    while !t.done() && !t.take("}") {
        if t.take("rpc") {
            let name = t.next();
            let (input, client_stream) = side(t);
            if t.take("returns") {
                let (output, server_stream) = side(t);
                out.methods.push(Method { name, input, output, client_stream, server_stream });
            }
        }
        t.skip();
    }
    Some(out)
}

/// The `.proto` files protobuf installs with its compiler, as far as their fields give a type.
const WELL_KNOWN: &[(&str, &str)] = &[
    ("google/protobuf/timestamp.proto", "message Timestamp { int64 seconds = 1; int32 nanos = 2; }"),
    ("google/protobuf/duration.proto", "message Duration { int64 seconds = 1; int32 nanos = 2; }"),
    ("google/protobuf/empty.proto", "message Empty {}"),
    ("google/protobuf/any.proto", "message Any { string type_url = 1; bytes value = 2; }"),
    ("google/protobuf/field_mask.proto", "message FieldMask { repeated string paths = 1; }"),
    ("google/protobuf/struct.proto", "message Struct { map<string, Value> fields = 1; } enum NullValue { NULL_VALUE = 0; } message ListValue { repeated Value values = 1; } message Value { oneof kind { NullValue null_value = 1; double number_value = 2; string string_value = 3; bool bool_value = 4; Struct struct_value = 5; ListValue list_value = 6; } }"),
    ("google/protobuf/wrappers.proto", "message DoubleValue { double value = 1; } message FloatValue { float value = 1; } message Int64Value { int64 value = 1; } message UInt64Value { uint64 value = 1; } message Int32Value { int32 value = 1; } message UInt32Value { uint32 value = 1; } message BoolValue { bool value = 1; } message StringValue { string value = 1; } message BytesValue { bytes value = 1; }"),
];

/// The names a `.proto` file gives, from the outermost scope: `pkg.Outer.Inner`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Message,
    Enum,
}

/// The files the generated code used by the repository comes from, with their imports.
#[derive(Default)]
pub(crate) struct Protos {
    pub files: Vec<ProtoFile>,
    names: HashMap<String, Kind>,
}

impl Protos {
    /// The files `wanted` names (`eva/v1/model.proto`) among those below `roots`, and the files they import. A name several
    /// files of the repository answer to brings them all: a generated type then has the members they agree on.
    pub(crate) fn load(roots: &[PathBuf], wanted: &HashSet<String>) -> Self {
        if wanted.is_empty() {
            return Self::default();
        }
        Self::read(&below(roots), wanted)
    }

    /// Every `.proto` file below `roots`.
    pub(crate) fn all(roots: &[PathBuf]) -> Self {
        let found = below(roots);
        let wanted = found.iter().map(|p| p.rsplit('/').next().unwrap_or(p).to_owned()).collect();
        Self::read(&found, &wanted)
    }

    fn read(found: &[String], wanted: &HashSet<String>) -> Self {
        let mut pending: Vec<String> = wanted.iter().cloned().collect();
        pending.sort();
        let (mut seen, mut read) = (HashSet::new(), HashSet::new());
        let mut out = Self::default();
        while let Some(name) = pending.pop() {
            let name = name.trim_start_matches("./").to_owned();
            if !seen.insert(name.clone()) {
                continue;
            }
            let suffix = format!("/{name}");
            let mut hit = false;
            for path in found.iter().filter(|p| p.ends_with(&suffix)) {
                hit = true;
                if !read.insert(path.clone()) {
                    continue;
                }
                if std::fs::metadata(path).map_or(true, |m| m.len() > MAX_FILE_BYTES) {
                    continue;
                }
                let Ok(source) = std::fs::read_to_string(path) else { continue };
                let file = ProtoFile::parse(path, &source);
                pending.extend(file.imports.iter().cloned());
                out.files.push(file);
            }
            if let (false, Some((_, source))) = (hit, WELL_KNOWN.iter().find(|(known, _)| *known == name)) {
                out.files.push(ProtoFile::parse(&name, &format!("package google.protobuf; option java_package = \"com.google.protobuf\"; \
                    option java_multiple_files = true; option csharp_namespace = \"Google.Protobuf.WellKnownTypes\"; {source}")));
            }
        }
        out.files.sort_by(|a, b| a.path.cmp(&b.path));
        out.agree();
        for file in &out.files {
            for m in &file.messages {
                names_of(&file.package, m, &mut out.names);
            }
            for e in &file.enums {
                out.names.insert(join(&file.package, &e.name), Kind::Enum);
            }
        }
        out
    }

    /// A message, an enumeration or a service several files define (a draft next to the contract): once, with the fields, values
    /// and methods they agree on.
    fn agree(&mut self) {
        let mut messages: HashMap<String, Message> = HashMap::new();
        let mut enums: HashMap<String, Enum> = HashMap::new();
        let mut services: HashMap<String, Service> = HashMap::new();
        for file in &self.files {
            for m in &file.messages {
                messages.entry(join(&file.package, &m.name)).and_modify(|known| known.keep(m)).or_insert_with(|| m.clone());
            }
            for e in &file.enums {
                enums.entry(join(&file.package, &e.name)).and_modify(|known| known.values.retain(|v| e.values.contains(v))).or_insert_with(|| e.clone());
            }
            for s in &file.services {
                services.entry(join(&file.package, &s.name)).and_modify(|known| known.methods.retain(|m| s.methods.contains(m))).or_insert_with(|| s.clone());
            }
        }
        // (each name is left in the first file that has it)
        for file in &mut self.files {
            let package = file.package.clone();
            file.messages = file.messages.iter().filter_map(|m| messages.remove(&join(&package, &m.name))).collect();
            file.enums = file.enums.iter().filter_map(|e| enums.remove(&join(&package, &e.name))).collect();
            file.services = file.services.iter().filter_map(|s| services.remove(&join(&package, &s.name))).collect();
        }
    }

    /// The full name `written` stands for in `scope` (a package, or a message with its package): innermost scope first, as
    /// `protoc` looks names up.
    pub(crate) fn resolve(&self, written: &str, scope: &str) -> Option<(String, Kind)> {
        if let Some(absolute) = written.strip_prefix('.') {
            return self.names.get(absolute).map(|k| (absolute.to_owned(), *k));
        }
        let mut scope = scope;
        loop {
            let full = join(scope, written);
            if let Some(kind) = self.names.get(&full) {
                return Some((full, *kind));
            }
            if scope.is_empty() {
                return None;
            }
            scope = scope.rsplit_once('.').map_or("", |(outer, _)| outer);
        }
    }
}

impl Message {
    fn keep(&mut self, other: &Message) {
        self.fields.retain(|f| other.fields.contains(f));
        self.oneofs.retain(|o| other.oneofs.contains(o));
        self.messages.retain_mut(|m| other.messages.iter().find(|o| o.name == m.name).map(|o| m.keep(o)).is_some());
        self.enums.retain_mut(|e| other.enums.iter().find(|o| o.name == e.name).map(|o| e.values.retain(|v| o.values.contains(v))).is_some());
    }
}

fn below(roots: &[PathBuf]) -> Vec<String> {
    let mut found = Vec::new();
    for root in roots {
        walk(root, &mut found);
    }
    found.sort();
    found.dedup();
    found
}

fn names_of(scope: &str, m: &Message, names: &mut HashMap<String, Kind>) {
    let full = join(scope, &m.name);
    for inner in &m.messages {
        names_of(&full, inner, names);
    }
    for e in &m.enums {
        names.insert(join(&full, &e.name), Kind::Enum);
    }
    names.insert(full, Kind::Message);
}

pub(crate) fn join(scope: &str, name: &str) -> String {
    if scope.is_empty() { name.to_owned() } else { format!("{scope}.{name}") }
}

/// The `.proto` files below `root`, without the directories the indexer leaves out.
fn walk(root: &Path, found: &mut Vec<String>) {
    let excluded: HashSet<String> = crate::indexer::IndexConfig::default_exclude_dirs().into_iter().collect();
    let mut stack = vec![root.to_path_buf()];
    let mut directories = 0usize;
    while let Some(directory) = stack.pop() {
        directories += 1;
        if directories > MAX_DIRECTORIES {
            return;
        }
        for entry in std::fs::read_dir(&directory).into_iter().flatten().flatten() {
            let Ok(kind) = entry.file_type() else { continue };
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if kind.is_dir() {
                if !excluded.contains(name.as_ref()) && !name.starts_with('.') {
                    stack.push(entry.path());
                }
            } else if kind.is_file() && name.ends_with(".proto") {
                found.push(entry.path().to_string_lossy().into_owned());
            }
        }
    }
}

/// The directories to look for `.proto` files in: the indexed roots that hold a file of the graph; without any (a graph built
/// file by file) the deepest directory above all `files`, when it is not near the root of the disk.
pub(crate) fn roots(files: &[&str]) -> Vec<PathBuf> {
    let registered: Vec<PathBuf> = crate::parser_registry::workspace_roots().into_iter()
        .filter(|root| files.iter().any(|f| Path::new(f).starts_with(root))).collect();
    if !registered.is_empty() {
        return registered;
    }
    let mut common: Option<PathBuf> = None;
    for file in files {
        let Some(parent) = Path::new(file).parent() else { continue };
        common = Some(match common {
            None => parent.to_path_buf(),
            Some(mut c) => {
                while !parent.starts_with(&c) {
                    if !c.pop() {
                        return Vec::new();
                    }
                }
                c
            }
        });
    }
    common.filter(|c| c.components().count() > 2).into_iter().collect()
}
