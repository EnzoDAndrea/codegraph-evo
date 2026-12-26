// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! the C++ classes `protoc` and its gRPC plugin write for `.proto` files, as far as a call needs them:
//! the types and the results of their member functions.
use super::proto_types::{join, Enum, Field, Kind, Label, Message, ProtoFile, Protos, Service};
use std::collections::HashMap;

/// `(arguments, written result)` of each member function; a result is written with absolute names (`const ::eva::v1::Value&`).
#[derive(Clone, Debug, Default, PartialEq)]
struct Class {
    members: HashMap<String, Vec<(usize, String)>>,
    is_enum: bool,
}

/// The generated C++ classes and enumerations by qualified name (`eva::v1::Value`).
#[derive(Default)]
pub(crate) struct CppProtos {
    classes: HashMap<String, Class>,
    /// `Outer::Inner` -> `Outer_Inner`
    aliases: HashMap<String, String>,
    /// `eva::v1::ROLE_ADMIN` -> its enumeration
    constants: HashMap<String, String>,
    /// free and static functions: written result
    functions: HashMap<String, String>,
    /// the namespaces of the packages, with their outer ones
    pub(crate) namespaces: Vec<String>,
}

/// The accessor name of a field: lower case, a C++ keyword with `_`.
fn accessor(name: &str) -> String {
    const KEYWORDS: &[&str] = &["alignas", "alignof", "and", "asm", "auto", "bitand", "bitor", "bool", "break", "case", "catch", "char", "class", "compl",
        "const", "constexpr", "continue", "decltype", "default", "delete", "do", "double", "else", "enum", "explicit", "export", "extern", "false", "float",
        "for", "friend", "goto", "if", "inline", "int", "long", "mutable", "namespace", "new", "noexcept", "not", "nullptr", "operator", "or", "private",
        "protected", "public", "register", "requires", "return", "short", "signed", "sizeof", "static", "struct", "switch", "template", "this", "throw",
        "true", "try", "typedef", "typeid", "typename", "union", "unsigned", "using", "virtual", "void", "volatile", "while", "xor", "concept"];
    let name = name.to_lowercase();
    if KEYWORDS.contains(&name.as_str()) { format!("{name}_") } else { name }
}

fn namespace(package: &str) -> String {
    package.replace('.', "::")
}

fn scalar(ty: &str) -> Option<&'static str> {
    Some(match ty {
        "double" => "double",
        "float" => "float",
        "int32" | "sint32" | "sfixed32" => "int32_t",
        "int64" | "sint64" | "sfixed64" => "int64_t",
        "uint32" | "fixed32" => "uint32_t",
        "uint64" | "fixed64" => "uint64_t",
        "bool" => "bool",
        "string" | "bytes" => "std::string",
        _ => return None,
    })
}

/// A type of the generated code: a class handed over by reference, or a value.
struct Written {
    ty: String,
    class: bool,
}

impl CppProtos {
    pub(crate) fn is_empty(&self) -> bool {
        self.classes.is_empty()
    }

    pub(crate) fn new(protos: &Protos) -> Self {
        // the C++ name of every full proto name: `pkg.Outer.Inner` -> `pkg::Outer_Inner`
        let mut names: HashMap<String, String> = HashMap::new();
        for file in &protos.files {
            let space = namespace(&file.package);
            for m in &file.messages {
                name_message(&file.package, &space, "", m, &mut names);
            }
            for e in &file.enums {
                names.insert(join(&file.package, &e.name), qualified(&space, &e.name));
            }
        }
        let mut out = Self::default();
        for file in &protos.files {
            let mut space = namespace(&file.package);
            while !space.is_empty() && !out.namespaces.contains(&space) {
                out.namespaces.push(space.clone());
                space = space.rsplit_once("::").map_or(String::new(), |(outer, _)| outer.to_owned());
            }
        }
        for file in &protos.files {
            out.file(protos, &names, file);
        }
        out
    }

    fn file(&mut self, protos: &Protos, names: &HashMap<String, String>, file: &ProtoFile) {
        let space = namespace(&file.package);
        for e in &file.enums {
            self.enumeration(&qualified(&space, &e.name), &space, None, e);
        }
        for m in &file.messages {
            self.message(protos, names, &file.package, &space, "", m);
        }
        for s in &file.services {
            self.service(protos, names, &file.package, &space, s);
        }
    }

    fn enumeration(&mut self, name: &str, space: &str, outer: Option<(&str, &str)>, e: &Enum) {
        self.classes.insert(name.to_owned(), Class { is_enum: true, ..Class::default() });
        for value in &e.values {
            match outer {
                None => {
                    self.constants.insert(qualified(space, value), name.to_owned());
                }
                Some((class, _)) => {
                    // `Outer::VALUE` and `Outer_Kind_VALUE`
                    self.constants.insert(format!("{class}::{value}"), name.to_owned());
                    self.constants.insert(format!("{name}_{value}"), name.to_owned());
                }
            }
        }
        for (suffix, result) in [("Name", "const std::string&"), ("Parse", "bool"), ("IsValid", "bool")] {
            self.functions.insert(format!("{name}_{suffix}"), result.to_owned());
            if let Some((class, simple)) = outer {
                self.functions.insert(format!("{class}::{simple}_{suffix}"), result.to_owned());
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn message(&mut self, protos: &Protos, names: &HashMap<String, String>, scope: &str, space: &str, prefix: &str, m: &Message) {
        let full = join(scope, &m.name);
        let simple = format!("{prefix}{}", m.name);
        let name = qualified(space, &simple);
        for e in &m.enums {
            let inner = format!("{name}_{}", e.name);
            self.aliases.insert(format!("{name}::{}", e.name), inner.clone());
            self.enumeration(&inner, space, Some((&name, &e.name)), e);
        }
        for inner in &m.messages {
            self.aliases.insert(format!("{name}::{}", inner.name), format!("{name}_{}", inner.name));
            self.message(protos, names, &full, space, &format!("{simple}_"), inner);
        }
        let mut class = Class::default();
        let mut add = |member: String, arguments: usize, result: String| class.members.entry(member).or_default().push((arguments, result));
        for (member, arguments, result) in [("DebugString", 0, "std::string"), ("ShortDebugString", 0, "std::string"), ("Utf8DebugString", 0, "std::string"),
            ("SerializeAsString", 0, "std::string"), ("SerializePartialAsString", 0, "std::string"), ("GetTypeName", 0, "std::string"),
            ("InitializationErrorString", 0, "std::string"), ("ByteSizeLong", 0, "size_t"), ("IsInitialized", 0, "bool"), ("SerializeToString", 1, "bool"),
            ("SerializeToArray", 2, "bool"), ("ParseFromString", 1, "bool"), ("ParseFromArray", 2, "bool"), ("MergeFromString", 1, "bool")] {
            add(member.to_owned(), arguments, result.to_owned());
        }
        add("default_instance".into(), 0, format!("const ::{name}&"));
        add("New".into(), 0, format!("::{name}*"));
        self.functions.insert(format!("{name}::default_instance"), format!("const ::{name}&"));
        for f in &m.fields {
            let Some(written) = type_of(protos, names, &f.ty, &full) else { continue };
            field(f, &written, &mut add);
        }
        for oneof in &m.oneofs {
            let case = format!("{}Case", camel(oneof));
            add(format!("{}_case", oneof.to_lowercase()), 0, format!("::{name}::{case}"));
        }
        for oneof in &m.oneofs {
            let case = format!("{name}::{}Case", camel(oneof));
            self.classes.insert(case, Class { is_enum: true, ..Class::default() });
        }
        self.classes.insert(name, class);
    }

    fn service(&mut self, protos: &Protos, names: &HashMap<String, String>, package: &str, space: &str, s: &Service) {
        let name = qualified(space, &s.name);
        let mut stub = Class::default();
        for m in &s.methods {
            let (Some(input), Some(output)) = (type_of(protos, names, &m.input, package), type_of(protos, names, &m.output, package)) else { continue };
            let (arguments, result) = match (m.client_stream, m.server_stream) {
                (false, false) => (3, "grpc::Status".to_owned()),
                (false, true) => (2, format!("std::unique_ptr<grpc::ClientReader<{}>>", output.ty)),
                (true, false) => (2, format!("std::unique_ptr<grpc::ClientWriter<{}>>", input.ty)),
                (true, true) => (1, format!("std::unique_ptr<grpc::ClientReaderWriter<{},{}>>", input.ty, output.ty)),
            };
            stub.members.entry(m.name.clone()).or_default().push((arguments, result));
        }
        // (the base of the server's implementation: `class Impl final : public v1::ModelService::Service`)
        let mut implementation = Class::default();
        for m in &s.methods {
            implementation.members.entry(m.name.clone()).or_default().push((3, "grpc::Status".to_owned()));
        }
        for base in ["Service", "CallbackService", "AsyncService"] {
            self.classes.insert(format!("{name}::{base}"), implementation.clone());
        }
        self.classes.insert(format!("{name}::Stub"), stub.clone());
        self.classes.insert(format!("{name}::StubInterface"), stub);
        self.functions.insert(format!("{name}::NewStub"), format!("std::unique_ptr<::{name}::Stub>"));
    }

    /// The generated type a qualified name stands for.
    pub(crate) fn canonical(&self, qualified: &str) -> Option<String> {
        if self.classes.contains_key(qualified) {
            return Some(qualified.to_owned());
        }
        if let Some(target) = self.aliases.get(qualified) {
            return Some(target.clone());
        }
        // `Outer::Middle::Inner`: the innermost alias first
        let (outer, inner) = qualified.rsplit_once("::")?;
        let outer = self.aliases.get(outer)?;
        self.canonical(&format!("{outer}::{inner}"))
    }

    /// Whether the generated class `name` has a member `member`.
    pub(crate) fn has(&self, name: &str, member: &str) -> bool {
        self.classes.get(name).is_some_and(|c| c.members.contains_key(member))
    }

    /// Whether the generated type `name` is an enumeration.
    pub(crate) fn is_enum(&self, name: &str) -> bool {
        self.classes.get(name).is_some_and(|c| c.is_enum)
    }

    /// The written result of `name.member(…)` with `n` arguments: None when the generated type has no such member, or several.
    pub(crate) fn member(&self, name: &str, member: &str, n: usize) -> Option<&str> {
        let mut fitting = self.classes.get(name)?.members.get(member)?.iter().filter(|(arguments, _)| *arguments == n);
        let (_, result) = fitting.next()?;
        fitting.all(|(_, other)| other == result).then_some(result)
    }

    /// The enumeration of a constant, by qualified name.
    pub(crate) fn constant(&self, qualified: &str) -> Option<&str> {
        self.constants.get(qualified).map(String::as_str)
    }

    /// The written result of a generated free or static function, by qualified name.
    pub(crate) fn function(&self, qualified: &str) -> Option<&str> {
        self.functions.get(qualified).map(String::as_str)
    }

    /// The qualified names `written` (`v1::Value`) may stand for by the end of a package's namespace (`eva::v1`): one package only.
    pub(crate) fn by_package(&self, written: &str) -> Option<String> {
        let first = written.split("::").next().filter(|f| f.len() < written.len())?;
        let mut found = self.namespaces.iter().filter(|n| n.as_str() == first || n.ends_with(&format!("::{first}")));
        let one = found.next()?;
        found.next().is_none().then(|| format!("{}{written}", one.strip_suffix(first).unwrap_or("")))
    }
}

fn qualified(space: &str, name: &str) -> String {
    if space.is_empty() { name.to_owned() } else { format!("{space}::{name}") }
}

fn camel(name: &str) -> String {
    name.split('_').map(|w| w[..w.len().min(1)].to_uppercase() + w.get(1..).unwrap_or("")).collect()
}

fn name_message(scope: &str, space: &str, prefix: &str, m: &Message, names: &mut HashMap<String, String>) {
    let full = join(scope, &m.name);
    let simple = format!("{prefix}{}", m.name);
    for inner in &m.messages {
        name_message(&full, space, &format!("{simple}_"), inner, names);
    }
    for e in &m.enums {
        names.insert(join(&full, &e.name), qualified(space, &format!("{simple}_{}", e.name)));
    }
    names.insert(full, qualified(space, &simple));
}

fn type_of(protos: &Protos, names: &HashMap<String, String>, ty: &str, scope: &str) -> Option<Written> {
    if let Some(name) = scalar(ty) {
        return Some(Written { ty: name.to_owned(), class: name == "std::string" });
    }
    let (full, kind) = protos.resolve(ty, scope)?;
    Some(Written { ty: format!("::{}", names.get(&full)?), class: kind == Kind::Message })
}

/// The accessors of a field.
fn field(f: &Field, written: &Written, add: &mut impl FnMut(String, usize, String)) {
    let name = accessor(&f.name);
    let bare = name.clone();
    let Written { ty, class } = written;
    let read = if *class { format!("const {ty}&") } else { ty.clone() };
    let text = ty == "std::string";
    add(format!("clear_{bare}"), 0, "void".into());
    match &f.label {
        Label::Single => {
            add(name, 0, read);
            add(format!("has_{bare}"), 0, "bool".into());
            add(format!("set_{bare}"), 1, "void".into());
            if *class {
                add(format!("mutable_{bare}"), 0, format!("{ty}*"));
                add(format!("release_{bare}"), 0, format!("{ty}*"));
            }
        }
        Label::Repeated => {
            let holder = if *class { "google::protobuf::RepeatedPtrField" } else { "google::protobuf::RepeatedField" };
            add(name.clone(), 0, format!("const {holder}<{ty}>&"));
            add(name, 1, read);
            add(format!("{bare}_size"), 0, "int".into());
            add(format!("mutable_{bare}"), 0, format!("{holder}<{ty}>*"));
            if *class {
                add(format!("mutable_{bare}"), 1, format!("{ty}*"));
                add(format!("add_{bare}"), 0, format!("{ty}*"));
            }
            if text || !*class {
                add(format!("add_{bare}"), 1, "void".into());
                add(format!("set_{bare}"), 2, "void".into());
            }
        }
        Label::Map(key) => {
            let key = scalar(key).unwrap_or("std::string");
            add(name, 0, format!("const google::protobuf::Map<{key},{ty}>&"));
            add(format!("{bare}_size"), 0, "int".into());
            add(format!("mutable_{bare}"), 0, format!("google::protobuf::Map<{key},{ty}>*"));
        }
    }
}
