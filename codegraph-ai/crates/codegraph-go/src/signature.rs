// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
// the package facts the
// server's Go pass needs, taken from the syntax tree of one file. Method signatures are written without parameter
// names, with every type normalised: a predeclared identifier as written, a type of the file's package as `@Name`
// (the server qualifies it with the package), a qualified type as `"import/path".Name` (the file's imports; an
// unknown alias stays `?alias.Name`), every other token as written without layout.
use std::collections::HashMap;
use tree_sitter::Node;

const PREDECLARED: &[&str] = &[
    "any", "bool", "byte", "comparable", "complex64", "complex128", "error", "float32", "float64", "int", "int8",
    "int16", "int32", "int64", "rune", "string", "uint", "uint8", "uint16", "uint32", "uint64", "uintptr",
];

fn text<'a>(node: Node<'_>, source: &'a [u8]) -> &'a str {
    node.utf8_text(source).unwrap_or_default()
}

fn word(s: &str) -> bool {
    s.chars().next().is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '@' || c == '"' || c == '?')
}

/// The normalised text of a type.
pub(crate) fn normalize_type(node: Node<'_>, source: &[u8], imports: &HashMap<String, String>) -> String {
    let mut out = String::new();
    push_type(node, source, imports, &mut out);
    out
}

fn push(out: &mut String, token: &str) {
    if out.chars().last().is_some_and(|c| c.is_alphanumeric() || c == '_') && word(token) {
        out.push(' ');
    }
    out.push_str(token);
}

fn push_type(node: Node<'_>, source: &[u8], imports: &HashMap<String, String>, out: &mut String) {
    match node.kind() {
        "type_identifier" => {
            let name = text(node, source);
            if PREDECLARED.contains(&name) {
                push(out, name);
            } else {
                push(out, &format!("@{name}"));
            }
        }
        "qualified_type" => {
            let package = node.child_by_field_name("package").map(|n| text(n, source)).unwrap_or_default();
            let name = node.child_by_field_name("name").map(|n| text(n, source)).unwrap_or_default();
            match imports.get(package) {
                Some(path) => push(out, &format!("\"{path}\".{name}")),
                None => push(out, &format!("?{package}.{name}")),
            }
        }
        "parameter_list" => {
            push(out, "(");
            push(out, &parameters(node, source, imports).join(","));
            out.push(')');
        }
        "comment" => {}
        _ if node.child_count() == 0 => push(out, text(node, source)),
        _ => {
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                push_type(child, source, imports, out);
            }
        }
    }
}

/// The parameter types of a `parameter_list`, one per declared name (one for an unnamed parameter).
fn parameters(list: Node<'_>, source: &[u8], imports: &HashMap<String, String>) -> Vec<String> {
    let mut out = Vec::new();
    let mut cursor = list.walk();
    for child in list.named_children(&mut cursor) {
        let Some(ty) = child.child_by_field_name("type") else { continue };
        let ty = normalize_type(ty, source, imports);
        match child.kind() {
            "parameter_declaration" => {
                let mut names = child.walk();
                let count = child.children_by_field_name("name", &mut names).count().max(1);
                out.extend(std::iter::repeat(ty).take(count));
            }
            "variadic_parameter_declaration" => out.push(format!("...{ty}")),
            _ => {}
        }
    }
    out
}

/// `name(params)(results)` of a method declaration or an interface method element.
pub(crate) fn method_signature(node: Node<'_>, source: &[u8], imports: &HashMap<String, String>) -> Option<String> {
    let name = text(node.child_by_field_name("name")?, source);
    let params = parameters(node.child_by_field_name("parameters")?, source, imports).join(",");
    let results = match node.child_by_field_name("result") {
        None => String::new(),
        Some(r) if r.kind() == "parameter_list" => parameters(r, source, imports).join(","),
        Some(r) => normalize_type(r, source, imports),
    };
    Some(format!("{name}({params})({results})"))
}

/// The package-local type a field, variable or receiver of this type denotes (`T` or `*T`, T not predeclared).
pub(crate) fn local_type_name(node: Node<'_>, source: &[u8]) -> Option<String> {
    match node.kind() {
        "type_identifier" => Some(text(node, source).to_owned()).filter(|n| !PREDECLARED.contains(&n.as_str())),
        "pointer_type" => {
            let mut cursor = node.walk();
            let inner = node.named_children(&mut cursor).next()?;
            (inner.kind() == "type_identifier").then(|| local_type_name(inner, source)).flatten()
        }
        _ => None,
    }
}

/// the name of an embedded type: a package-local `E`/`*E` as `local_type_name`, a qualified
/// `q.T`/`*q.T` as `q.T` (the server maps `q` through the file's imports and `go.mod`); None otherwise.
pub(crate) fn embedded_type_name(node: Node<'_>, source: &[u8]) -> Option<String> {
    match node.kind() {
        "qualified_type" => {
            let package = node.child_by_field_name("package")?;
            let name = node.child_by_field_name("name")?;
            (name.kind() == "type_identifier").then(|| format!("{}.{}", text(package, source), text(name, source)))
        }
        "pointer_type" => {
            let mut cursor = node.walk();
            let inner = node.named_children(&mut cursor).next()?;
            match inner.kind() {
                "qualified_type" => embedded_type_name(inner, source),
                _ => local_type_name(node, source),
            }
        }
        _ => local_type_name(node, source),
    }
}

/// Import alias → path of a file (`.` and `_` imports are not aliases).
pub(crate) fn imports(root: Node<'_>, source: &[u8]) -> HashMap<String, String> {
    fn walk(node: Node<'_>, source: &[u8], out: &mut HashMap<String, String>) {
        if node.kind() == "import_spec" {
            let Some(path) = node.child_by_field_name("path") else { return };
            let path = text(path, source).trim_matches('"').trim_matches('`').to_owned();
            let alias = match node.child_by_field_name("name") {
                Some(name) => text(name, source).to_owned(),
                None => path.rsplit('/').next().unwrap_or_default().to_owned(),
            };
            if alias != "." && alias != "_" {
                out.insert(alias, path);
            }
            return;
        }
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            walk(child, source, out);
        }
    }
    let mut out = HashMap::new();
    let mut cursor = root.walk();
    for child in root.named_children(&mut cursor).filter(|n| n.kind() == "import_declaration") {
        walk(child, source, &mut out);
    }
    out
}
