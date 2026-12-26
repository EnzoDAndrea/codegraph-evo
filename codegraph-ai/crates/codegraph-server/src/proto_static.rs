// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! the classes `protoc` and its gRPC plugins write for Java, Kotlin and C#, as library declarations of the
//! static evaluator (`type_flow_static.rs`): their members give the types of a chain and never take a link of the repository.
//!
//! A library file knows its types by simple name, so each class is declared once under a flat name (`com_shop_v1_Item_Builder`);
//! `names` gives the full name the sources use.
use super::proto_types::{join, Enum, Field, Kind, Label, Message, ProtoFile, Protos, Service};
use std::collections::HashMap;
use std::fmt::Write;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Target {
    Java,
    Kotlin,
    CSharp,
}

/// Prefix of the flat name of a generated class.
pub(crate) const FLAT: &str = "proto_";

#[derive(Default, Debug)]
pub(crate) struct Generated {
    pub source: String,
    /// full name in the sources (`com.shop.v1.Item.Builder`) -> flat name
    pub names: HashMap<String, String>,
}

/// protoc's `UnderscoresToCamelCase` with a capital first letter.
fn pascal(name: &str) -> String {
    let (mut out, mut capital) = (String::new(), true);
    for c in name.chars() {
        if c.is_ascii_alphabetic() {
            out.push(if capital { c.to_ascii_uppercase() } else { c });
            capital = false;
        } else {
            if c.is_ascii_digit() {
                out.push(c);
            }
            capital = true;
        }
    }
    out
}

fn decapitalized(name: &str) -> String {
    let mut c = name.chars();
    c.next().map(|f| f.to_ascii_lowercase().to_string() + c.as_str()).unwrap_or_default()
}

fn flat(full: &str) -> String {
    format!("{FLAT}{}", full.replace('.', "_"))
}

/// The class the Java types of a file without `java_multiple_files` are nested in.
fn outer_class(file: &ProtoFile) -> String {
    if let Some(name) = file.options.get("java_outer_classname") {
        return name.clone();
    }
    let stem = file.path.rsplit('/').next().unwrap_or("").trim_end_matches(".proto");
    let name = pascal(stem);
    fn takes(m: &Message, name: &str) -> bool {
        m.name == name || m.enums.iter().any(|e| e.name == name) || m.messages.iter().any(|m| takes(m, name))
    }
    let taken = file.messages.iter().any(|m| takes(m, &name)) || file.enums.iter().any(|e| e.name == name) || file.services.iter().any(|s| s.name == name);
    if taken { format!("{name}OuterClass") } else { name }
}

/// The package (Java, Kotlin) or namespace (C#) of a file.
fn space(file: &ProtoFile, target: Target) -> String {
    match target {
        Target::CSharp => file.options.get("csharp_namespace").cloned()
            .unwrap_or_else(|| file.package.split('.').map(pascal).collect::<Vec<_>>().join(".")),
        _ => file.options.get("java_package").cloned().unwrap_or_else(|| file.package.clone()),
    }
}

struct Writer<'a> {
    protos: &'a Protos,
    target: Target,
    /// full proto name -> full name in the sources
    named: HashMap<String, String>,
    out: Generated,
}

pub(crate) fn generate(protos: &Protos, target: Target) -> Generated {
    let mut w = Writer { protos, target, named: HashMap::new(), out: Generated::default() };
    for file in &protos.files {
        let mut top = space(file, target);
        if target != Target::CSharp && file.options.get("java_multiple_files").map(String::as_str) != Some("true") {
            top = join(&top, &outer_class(file));
        }
        for m in &file.messages {
            w.name(&file.package, &top, m);
        }
        for e in &file.enums {
            w.named.insert(join(&file.package, &e.name), join(&top, &e.name));
        }
    }
    if target != Target::CSharp {
        w.bytes();
    }
    for file in &protos.files {
        for m in &file.messages {
            w.message(&file.package, m);
        }
        for e in &file.enums {
            w.enumeration(&file.package, e);
        }
        for s in &file.services {
            w.service(file, s);
        }
    }
    let Generated { source, names } = w.out;
    let source = match target {
        Target::Java => format!("package java;\n{source}"),
        Target::Kotlin => format!("package proto.x\n{source}"),
        Target::CSharp => format!("namespace System {{\n{COLLECTIONS}{source}}}\n"),
    };
    Generated { source, names }
}

const COLLECTIONS: &str = "public sealed class RepeatedField<T> : IList<T> { public void AddRange(IEnumerable<T> values) { } public void Add(IEnumerable<T> values) { } public RepeatedField<T> Clone() => null; }
public sealed class AsyncUnaryCall<TResponse> { public Task<TResponse> ResponseAsync; public void Dispose() { } }
public sealed class MapField<TKey, TValue> : IDictionary<TKey, TValue> { public MapField<TKey, TValue> Clone() => null; }
";

/// One member of a class: a property (C#, Kotlin) and a method where the language has them.
struct Member {
    is_static: bool,
    name: String,
    result: String,
    parameters: Vec<String>,
}

fn member(name: &str, result: &str, parameters: &[&str]) -> Member {
    Member { is_static: false, name: name.to_owned(), result: result.to_owned(), parameters: parameters.iter().map(|p| (*p).to_owned()).collect() }
}

fn fixed(name: &str, result: &str, parameters: &[&str]) -> Member {
    Member { is_static: true, ..member(name, result, parameters) }
}

impl Writer<'_> {
    fn name(&mut self, scope: &str, top: &str, m: &Message) {
        let (full, shown) = (join(scope, &m.name), join(top, &m.name));
        // C#: the types nested in a message are in its class `Types`
        let inner = if self.target == Target::CSharp { join(&shown, "Types") } else { shown.clone() };
        for x in &m.messages {
            self.name(&full, &inner, x);
        }
        for e in &m.enums {
            self.named.insert(join(&full, &e.name), join(&inner, &e.name));
        }
        self.named.insert(full, shown);
    }

    /// Declares the class with the full name `shown`.
    fn class(&mut self, shown: &str, properties: &[(String, String)], members: &[Member]) {
        let name = flat(shown);
        self.out.names.insert(shown.to_owned(), name.clone());
        let out = &mut self.out.source;
        match self.target {
            Target::Java => {
                let _ = write!(out, "class {name} {{");
                for m in members {
                    let parameters: Vec<String> = m.parameters.iter().enumerate().map(|(i, p)| format!("{p} p{i}")).collect();
                    let _ = write!(out, " {}{} {}({});", if m.is_static { "static " } else { "" }, m.result, m.name, parameters.join(", "));
                }
                out.push_str(" }\n");
            }
            Target::Kotlin => {
                let _ = write!(out, "class {name} {{");
                for (p, ty) in properties {
                    let _ = write!(out, " val {p}: {ty};");
                }
                let function = |m: &Member| {
                    let parameters: Vec<String> = m.parameters.iter().enumerate().map(|(i, p)| format!("p{i}: {p}")).collect();
                    format!(" fun {}({}): {};", m.name, parameters.join(", "), m.result)
                };
                for m in members.iter().filter(|m| !m.is_static) {
                    out.push_str(&function(m));
                }
                let statics: String = members.iter().filter(|m| m.is_static).map(function).collect();
                if !statics.is_empty() {
                    let _ = write!(out, " companion object {{{statics} }}");
                }
                out.push_str(" }\n");
            }
            Target::CSharp => {
                let _ = write!(out, "public class {name} {{");
                for (p, ty) in properties {
                    let _ = write!(out, " public {ty} {p};");
                }
                for m in members {
                    let parameters: Vec<String> = m.parameters.iter().enumerate().map(|(i, p)| match p.strip_suffix('?') {
                        Some(p) => format!("{p} p{i} = default"),
                        None => format!("{p} p{i}"),
                    }).collect();
                    let body = if m.result == "void" { "{ }" } else { "=> null;" };
                    let _ = write!(out, " public {}{} {}({}) {body}", if m.is_static { "static " } else { "" }, m.result, m.name, parameters.join(", "));
                }
                out.push_str(" }\n");
            }
        }
    }

    /// `ByteString` of the Java runtime.
    fn bytes(&mut self) {
        let of = flat("com.google.protobuf.ByteString");
        let text = "String";
        let array = if self.target == Target::Java { "byte[]" } else { "ByteArray" };
        let int = if self.target == Target::Java { "int" } else { "Int" };
        let flag = if self.target == Target::Java { "boolean" } else { "Boolean" };
        self.class("com.google.protobuf.ByteString", &[], &[member("toByteArray", array, &[]), member("toStringUtf8", text, &[]), member("size", int, &[]),
            member("isEmpty", flag, &[]), fixed("copyFrom", &of, &[array]), fixed("copyFromUtf8", &of, &[text])]);
    }

    /// The written type of a field's value, and boxed.
    fn ty(&self, written: &str, scope: &str) -> Option<(String, String)> {
        let (java, boxed, kotlin, csharp) = match written {
            "double" => ("double", "Double", "Double", "double"),
            "float" => ("float", "Float", "Float", "float"),
            "int32" | "sint32" | "sfixed32" => ("int", "Integer", "Int", "int"),
            "uint32" | "fixed32" => ("int", "Integer", "Int", "uint"),
            "int64" | "sint64" | "sfixed64" => ("long", "Long", "Long", "long"),
            "uint64" | "fixed64" => ("long", "Long", "Long", "ulong"),
            "bool" => ("boolean", "Boolean", "Boolean", "bool"),
            "string" => ("String", "String", "String", "string"),
            "bytes" => {
                let of = if self.target == Target::CSharp { "ByteString".to_owned() } else { flat("com.google.protobuf.ByteString") };
                return Some((of.clone(), of));
            }
            _ => {
                let (full, _) = self.protos.resolve(written, scope)?;
                let of = flat(self.named.get(&full)?);
                return Some((of.clone(), of));
            }
        };
        Some(match self.target {
            Target::Java => (java.to_owned(), boxed.to_owned()),
            Target::Kotlin => (kotlin.to_owned(), kotlin.to_owned()),
            Target::CSharp => (csharp.to_owned(), csharp.to_owned()),
        })
    }

    fn is_message(&self, written: &str, scope: &str) -> bool {
        self.protos.resolve(written, scope).is_some_and(|(_, k)| k == Kind::Message)
    }

    fn enumeration(&mut self, scope: &str, e: &Enum) {
        let Some(shown) = self.named.get(&join(scope, &e.name)).cloned() else { return };
        let own = flat(&shown);
        let int = if self.target == Target::Kotlin { "Int" } else { "int" };
        if self.target == Target::CSharp {
            // the values are renamed (`COLOR_RED` -> `Red`): `Color.Red` is a value of the enumeration
            let prefix = e.name.chars().filter(|c| *c != '_').collect::<String>().to_lowercase();
            let values: Vec<String> = e.values.iter().map(|v| {
                let mut rest = v.as_str();
                let mut want = prefix.as_str();
                while let (Some(c), false) = (rest.chars().next(), want.is_empty()) {
                    if c == '_' {
                        rest = &rest[1..];
                    } else if want.starts_with(c.to_ascii_lowercase()) {
                        rest = &rest[1..];
                        want = &want[1..];
                    } else {
                        break;
                    }
                }
                let rest = if want.is_empty() && !rest.trim_matches('_').is_empty() { rest } else { v };
                pascal(&rest.to_lowercase())
            }).collect();
            self.out.names.insert(shown, own.clone());
            let _ = writeln!(self.out.source, "public enum {own} {{ {} }}", values.join(", "));
            return;
        }
        self.out.names.insert(shown, own.clone());
        let list = e.values.join(", ");
        let _ = match self.target {
            Target::Java => writeln!(self.out.source, "enum {own} {{ {list}, UNRECOGNIZED; {int} getNumber(); static {own} forNumber({int} n); }}"),
            _ => writeln!(self.out.source, "enum class {own} {{ {list}, UNRECOGNIZED; val number: Int; fun getNumber(): Int; companion object {{ fun forNumber(n: Int): {own}; }} }}"),
        };
    }

    fn message(&mut self, scope: &str, m: &Message) {
        let full = join(scope, &m.name);
        for x in &m.messages {
            self.message(&full, x);
        }
        for e in &m.enums {
            self.enumeration(&full, e);
        }
        let Some(shown) = self.named.get(&full).cloned() else { return };
        if self.target == Target::CSharp {
            self.csharp_message(&full, &shown, m);
        } else {
            self.java_message(&full, &shown, m);
        }
    }

    fn csharp_message(&mut self, full: &str, shown: &str, m: &Message) {
        let own = flat(shown);
        let mut properties = vec![("Parser".to_owned(), "MessageParser".to_owned())];
        for f in &m.fields {
            let Some((ty, _)) = self.ty(&f.ty, full) else { continue };
            let mut name = pascal(&f.name);
            if name == m.name {
                name.push('_');
            }
            let ty = match &f.label {
                Label::Single => ty,
                Label::Repeated => format!("RepeatedField<{ty}>"),
                Label::Map(k) => format!("MapField<{}, {ty}>", self.ty(k, full).map_or_else(|| "string".to_owned(), |t| t.0)),
            };
            properties.push((name.clone(), ty));
            properties.push((format!("Has{name}"), "bool".to_owned()));
        }
        for o in &m.oneofs {
            let case = format!("{shown}.{}OneofCase", pascal(o));
            properties.push((format!("{}Case", pascal(o)), flat(&case)));
            self.out.names.insert(case.clone(), flat(&case));
            let values: Vec<String> = std::iter::once("None".to_owned()).chain(m.fields.iter().map(|f| pascal(&f.name))).collect();
            let _ = writeln!(self.out.source, "public enum {} {{ {} }}", flat(&case), values.join(", "));
        }
        self.class(shown, &properties, &[member("Clone", &own, &[]), member("MergeFrom", "void", &[&own]), member("CalculateSize", "int", &[]),
            member("ToByteArray", "byte[]", &[]), member("ToByteString", "ByteString", &[])]);
    }

    fn java_message(&mut self, full: &str, shown: &str, m: &Message) {
        let kotlin = self.target == Target::Kotlin;
        let own = flat(shown);
        let builder = format!("{shown}.Builder");
        let made = flat(&builder);
        let (int, flag, void, array, any) = if kotlin { ("Int", "Boolean", "Unit", "ByteArray", "Any") } else { ("int", "boolean", "void", "byte[]", "Object") };
        let _ = void;
        let bytes = flat("com.google.protobuf.ByteString");
        let (mut read, mut write) = (Vec::new(), Vec::new());
        let (mut properties, mut own_properties) = (Vec::new(), Vec::new());
        for f in &m.fields {
            let Some((ty, boxed)) = self.ty(&f.ty, full) else { continue };
            let message = self.is_message(&f.ty, full);
            self.java_field(f, &ty, &boxed, message, &made, full, &mut read, &mut write, &mut properties);
        }
        for o in &m.oneofs {
            let name = pascal(o);
            let case = format!("{shown}.{name}Case");
            read.push(member(&format!("get{name}Case"), &flat(&case), &[]));
            properties.push((format!("{}Case", decapitalized(&name)), flat(&case)));
            self.out.names.insert(case.clone(), flat(&case));
            let values: Vec<String> = m.fields.iter().map(|f| f.name.to_uppercase()).chain(std::iter::once(format!("{}_NOT_SET", o.to_uppercase()))).collect();
            let keyword = if kotlin { "enum class" } else { "enum" };
            let _ = writeln!(self.out.source, "{keyword} {} {{ {} }}", flat(&case), values.join(", "));
        }
        own_properties.extend(properties.iter().cloned());
        let mut members: Vec<Member> = read.iter().map(|r| member(&r.name, &r.result, &r.parameters.iter().map(String::as_str).collect::<Vec<_>>())).collect();
        members.extend([member("toBuilder", &made, &[]), member("toByteArray", array, &[]), member("toByteString", &bytes, &[]), member("getSerializedSize", int, &[]),
            member("isInitialized", flag, &[]), member("equals", flag, &[any]), member("hashCode", int, &[]), member("toString", "String", &[]),
            fixed("newBuilder", &made, &[]), fixed("newBuilder", &made, &[&own]), fixed("getDefaultInstance", &own, &[]), fixed("parseFrom", &own, &[any])]);
        self.class(shown, &own_properties, &members);
        read.extend(write);
        read.extend([member("build", &own, &[]), member("buildPartial", &own, &[]), member("clear", &made, &[]), member("mergeFrom", &made, &[&own])]);
        self.class(&builder, &properties, &read);
    }

    #[allow(clippy::too_many_arguments)]
    fn java_field(&self, f: &Field, ty: &str, boxed: &str, message: bool, made: &str, full: &str, read: &mut Vec<Member>, write: &mut Vec<Member>,
        properties: &mut Vec<(String, String)>) {
        let kotlin = self.target == Target::Kotlin;
        let (int, flag) = if kotlin { ("Int", "Boolean") } else { ("int", "boolean") };
        let name = pascal(&f.name);
        let small = decapitalized(&name);
        write.push(member(&format!("clear{name}"), made, &[]));
        // the builder of a message field: `getPriceBuilder()`
        let nested = self.protos.resolve(&f.ty, full).and_then(|(n, _)| self.named.get(&n)).map(|n| flat(&format!("{n}.Builder")));
        match &f.label {
            Label::Single => {
                read.push(member(&format!("get{name}"), ty, &[]));
                read.push(member(&format!("has{name}"), flag, &[]));
                properties.push((small, ty.to_owned()));
                write.push(member(&format!("set{name}"), made, &[ty]));
                if let (true, Some(b)) = (message, nested) {
                    write.push(member(&format!("set{name}"), made, &[&b]));
                    write.push(member(&format!("merge{name}"), made, &[ty]));
                    write.push(member(&format!("get{name}Builder"), &b, &[]));
                }
            }
            Label::Repeated => {
                read.push(member(&format!("get{name}List"), &format!("List<{boxed}>"), &[]));
                read.push(member(&format!("get{name}Count"), int, &[]));
                read.push(member(&format!("get{name}"), ty, &[int]));
                properties.push((format!("{small}List"), format!("List<{boxed}>")));
                properties.push((format!("{small}Count"), int.to_owned()));
                write.push(member(&format!("add{name}"), made, &[ty]));
                write.push(member(&format!("set{name}"), made, &[int, ty]));
                write.push(member(&format!("addAll{name}"), made, &[&format!("Iterable<{boxed}>")]));
                if let (true, Some(b)) = (message, nested) {
                    write.push(member(&format!("add{name}"), made, &[&b]));
                    write.push(member(&format!("add{name}Builder"), &b, &[]));
                }
            }
            Label::Map(key) => {
                let (k, k_boxed) = self.ty(key, full).unwrap_or_else(|| ("String".to_owned(), "String".to_owned()));
                read.push(member(&format!("get{name}Map"), &format!("Map<{k_boxed}, {boxed}>"), &[]));
                read.push(member(&format!("get{name}Count"), int, &[]));
                read.push(member(&format!("contains{name}"), flag, &[&k]));
                read.push(member(&format!("get{name}OrDefault"), ty, &[&k, ty]));
                read.push(member(&format!("get{name}OrThrow"), ty, &[&k]));
                properties.push((format!("{small}Map"), format!("Map<{k_boxed}, {boxed}>")));
                properties.push((format!("{small}Count"), int.to_owned()));
                write.push(member(&format!("put{name}"), made, &[&k, ty]));
                write.push(member(&format!("putAll{name}"), made, &[&format!("Map<{k_boxed}, {boxed}>")]));
                write.push(member(&format!("remove{name}"), made, &[&k]));
            }
        }
    }

    fn service(&mut self, file: &ProtoFile, s: &Service) {
        let top = space(file, self.target);
        let types: Vec<(String, String, String, bool, bool)> = s.methods.iter().filter_map(|m| {
            Some((m.name.clone(), self.ty(&m.input, &file.package)?.0, self.ty(&m.output, &file.package)?.0, m.client_stream, m.server_stream))
        }).collect();
        if self.target == Target::CSharp {
            let holder = join(&top, &s.name);
            let extra = ["Metadata?", "DateTime?", "CancellationToken?"];
            let client: Vec<Member> = types.iter().flat_map(|(name, input, output, up, down)| match (up, down) {
                (false, false) => vec![
                    member(name, output, &[&[input.as_str()][..], &extra[..]].concat()),
                    member(name, output, &[input, "CallOptions"]),
                    member(&format!("{name}Async"), &format!("AsyncUnaryCall<{output}>"), &[&[input.as_str()][..], &extra[..]].concat()),
                    member(&format!("{name}Async"), &format!("AsyncUnaryCall<{output}>"), &[input, "CallOptions"]),
                ],
                (false, true) => vec![member(name, &format!("AsyncServerStreamingCall<{output}>"), &[&[input.as_str()][..], &extra[..]].concat())],
                (true, false) => vec![member(name, &format!("AsyncClientStreamingCall<{input}, {output}>"), &extra)],
                (true, true) => vec![member(name, &format!("AsyncDuplexStreamingCall<{input}, {output}>"), &extra)],
            }).collect();
            let base: Vec<Member> = types.iter().map(|(name, input, output, up, down)| {
                let taken = if *up { format!("IAsyncStreamReader<{input}>") } else { input.clone() };
                if *down {
                    member(name, "Task", &[&taken, &format!("IServerStreamWriter<{output}>"), "ServerCallContext"])
                } else {
                    member(name, &format!("Task<{output}>"), &[&taken, "ServerCallContext"])
                }
            }).collect();
            self.class(&format!("{holder}.{}Client", s.name), &[], &client);
            self.class(&format!("{holder}.{}Base", s.name), &[], &base);
            self.class(&holder, &[], &[]);
            return;
        }
        let holder = join(&top, &format!("{}Grpc", s.name));
        let any = if self.target == Target::Kotlin { "Any" } else { "Object" };
        let void = if self.target == Target::Kotlin { "Unit" } else { "void" };
        let call = |name: &str| decapitalized(&pascal(name));
        let blocking: Vec<Member> = types.iter().filter(|t| !t.3).map(|(name, input, output, _, down)| {
            member(&call(name), &if *down { format!("Iterator<{output}>") } else { output.clone() }, &[input])
        }).collect();
        let several: Vec<Member> = types.iter().map(|(name, input, _, up, _)| {
            if *up { member(&call(name), any, &[any]) } else { member(&call(name), void, &[input, any]) }
        }).collect();
        let future: Vec<Member> = types.iter().filter(|t| !t.3 && !t.4).map(|(name, input, output, ..)| {
            member(&call(name), &format!("ListenableFuture<{output}>"), &[input])
        }).collect();
        let mut makers = Vec::new();
        for (kind, maker, members) in [("BlockingStub", "newBlockingStub", blocking), ("Stub", "newStub", several), ("FutureStub", "newFutureStub", future)] {
            let shown = format!("{holder}.{}{kind}", s.name);
            let own = flat(&shown);
            let mut members = members;
            for (with, parameters) in [("withDeadlineAfter", &[any, any][..]), ("withInterceptors", &[any]), ("withCallCredentials", &[any]), ("withWaitForReady", &[])] {
                members.push(member(with, &own, parameters));
            }
            self.class(&shown, &[], &members);
            makers.push(fixed(maker, &own, &[any]));
        }
        let implementation: Vec<Member> = types.iter().map(|(name, input, _, up, _)| {
            if *up { member(&call(name), any, &[any]) } else { member(&call(name), void, &[input, any]) }
        }).chain(std::iter::once(member("bindService", any, &[]))).collect();
        self.class(&format!("{holder}.{}ImplBase", s.name), &[], &implementation);
        self.class(&holder, &[], &makers);
        if self.target == Target::Kotlin {
            // grpc-kotlin
            let holder = join(&top, &format!("{}GrpcKt", s.name));
            let suspend: Vec<Member> = types.iter().map(|(name, input, output, up, down)| {
                let (taken, given) = (if *up { format!("Flow<{input}>") } else { input.clone() }, if *down { format!("Flow<{output}>") } else { output.clone() });
                member(&call(name), &given, &[&taken])
            }).collect();
            self.class(&format!("{holder}.{}CoroutineStub", s.name), &[], &suspend);
            self.class(&format!("{holder}.{}CoroutineImplBase", s.name), &[], &suspend);
            self.class(&holder, &[], &[]);
        }
    }
}
