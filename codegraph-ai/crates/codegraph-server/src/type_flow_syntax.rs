// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! the readers of the syntax trees (calls, declarations, parameters, fields) of the common type-flow pass.
use super::*;

pub(super) fn names_two(left: Node) -> bool {
    named_children(left).len() == 2
}

pub(super) fn parent_directory(path: &str) -> String {
    path.rsplit_once('/').map(|(d, _)| d.to_owned()).unwrap_or_default()
}

/// The return type written after the parameter list of a signature (`func m() T`), for the parsers that do not record `return_type`.
pub(super) fn return_from_signature(f: Family, signature: &str) -> Option<String> {
    if f != Family::Go {
        return None;
    }
    let open = signature.find('(')?;
    let mut depth = 0i32;
    let mut close = None;
    for (i, c) in signature[open..].char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    close = Some(open + i);
                    break;
                }
            }
            _ => {}
        }
    }
    let rest = signature[close? + 1..].trim_start();
    let rest = rest.strip_prefix("->").or_else(|| rest.strip_prefix(':')).unwrap_or(if f == Family::Go { rest } else { "" });
    let end = rest.find(['{', '=']).unwrap_or(rest.len());
    let ty = rest[..end].trim().trim_end_matches(':').trim();
    (!ty.is_empty()).then(|| ty.to_owned())
}

/// the written parameter types of a C++ function node.
pub(super) fn param_types_of(f: Family, node: &GraphNode) -> Option<Vec<String>> {
    if f != Family::Cpp {
        return None;
    }
    // `(const Slice&,int)const`: the list up to its matching parenthesis
    let sig = node.properties.get_string("cpp_parameter_signature")?.trim();
    let body = sig.strip_prefix('(')?;
    let mut depth = 1i32;
    let mut end = None;
    for (i, c) in body.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    end = Some(i);
                    break;
                }
            }
            _ => {}
        }
    }
    let inner = body[..end?].trim();
    if inner.is_empty() || inner == "void" {
        return Some(Vec::new());
    }
    Some(split_top(inner, ',').into_iter().map(|p| p.trim().to_owned()).collect())
}

/// The argument expressions of a call node.
pub(super) fn call_arguments<'t>(call: Node<'t>) -> Option<Vec<Node<'t>>> {
    let list = call.child_by_field_name("arguments")?;
    Some(named_children(list).into_iter().filter(|a| !matches!(a.kind(), "comment" | "line_comment" | "block_comment")).collect())
}

pub(super) fn text<'a>(node: Node, src: &'a [u8]) -> &'a str {
    std::str::from_utf8(&src[node.start_byte()..node.end_byte()]).unwrap_or("")
}

pub(super) fn named_children<'t>(node: Node<'t>) -> Vec<Node<'t>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor).collect()
}

pub(super) fn arguments_count(node: Option<Node>) -> usize {
    node.map(|args| named_children(args).iter().filter(|c| !c.is_extra() && c.kind() != "comment").count()).unwrap_or(0)
}

pub(super) fn last_identifier(text: &str) -> &str {
    text.rsplit(|c: char| !(c.is_alphanumeric() || c == '_')).find(|s| !s.is_empty()).unwrap_or("")
}

/// The call shape of a call node.
pub(super) fn shape<'t>(f: Family, call: Node<'t>, src: &[u8]) -> Option<Shape<'t>> {
    let field = |n: Node<'t>, name: &str| n.child_by_field_name(name);
    match f {
        Family::Rust => {
            let function = field(call, "function")?;
            let arity = arguments_count(field(call, "arguments"));
            let function = if function.kind() == "generic_function" { field(function, "function")? } else { function };
            match function.kind() {
                "field_expression" => Some(Shape::Method { receiver: field(function, "value")?, name: text(field(function, "field")?, src).to_owned(), arity }),
                "identifier" => Some(Shape::Free { name: text(function, src).to_owned(), arity }),
                "scoped_identifier" => Some(Shape::Path { qualifier: text(field(function, "path")?, src).to_owned(), name: text(field(function, "name")?, src).to_owned(), arity }),
                _ => None,
            }
        }
        Family::Cpp => {
            if call.kind() == "new_expression" {
                return Some(Shape::New { ty: text(field(call, "type")?, src).to_owned(), arity: arguments_count(field(call, "arguments")) });
            }
            let function = field(call, "function")?;
            let arity = arguments_count(field(call, "arguments"));
            match function.kind() {
                "field_expression" => {
                    let name = field(function, "field")?;
                    let name = if name.kind() == "template_method" { field(name, "name")? } else { name };
                    Some(Shape::Method { receiver: field(function, "argument")?, name: text(name, src).to_owned(), arity })
                }
                "identifier" => Some(Shape::Free { name: text(function, src).to_owned(), arity }),
                "template_function" => Some(Shape::Free { name: text(field(function, "name")?, src).to_owned(), arity }),
                "qualified_identifier" => {
                    let name = field(function, "name")?;
                    let name = if name.kind() == "template_function" { field(name, "name")? } else { name };
                    if name.kind() == "qualified_identifier" {
                        // `a::b::f`: the innermost scope is the qualifier
                        let full = text(function, src);
                        let (qualifier, last) = full.rsplit_once("::")?;
                        return Some(Shape::Path { qualifier: qualifier.to_owned(), name: last_identifier(last).to_owned(), arity });
                    }
                    Some(Shape::Path { qualifier: text(field(function, "scope")?, src).to_owned(), name: text(name, src).to_owned(), arity })
                }
                _ => None,
            }
        }
        Family::Java | Family::CSharp | Family::Kotlin => None,
        Family::Go => {
            let function = field(call, "function")?;
            // `f[T]()` (or an element that is called: no function has that name)
            let function = if function.kind() == "index_expression" { field(function, "operand")? } else { function };
            let arity = arguments_count(field(call, "arguments"));
            match function.kind() {
                "selector_expression" => Some(Shape::Method { receiver: field(function, "operand")?, name: text(field(function, "field")?, src).to_owned(), arity }),
                "identifier" => Some(Shape::Free { name: text(function, src).to_owned(), arity }),
                _ => None,
            }
        }
    }
}

/// The names a declaration statement introduces.
pub(super) fn decls<'t>(f: Family, stmt: Node<'t>, src: &[u8]) -> Vec<Decl<'t>> {
    let field = |n: Node<'t>, name: &str| n.child_by_field_name(name);
    let mut out = Vec::new();
    let simple_name = |n: Node| -> Option<String> {
        let mut n = n;
        // C/C++ declarators: `*x`, `&x`, `x[3]`
        while matches!(n.kind(), "pointer_declarator" | "reference_declarator" | "array_declarator" | "init_declarator" | "parenthesized_declarator") {
            n = n.child_by_field_name("declarator").or_else(|| named_children(n).into_iter().last())?;
        }
        matches!(n.kind(), "identifier" | "field_identifier").then(|| text(n, src).to_owned())
    };
    match f {
        Family::Rust => {
            if stmt.kind() == "let_declaration" {
                if let Some(pattern) = field(stmt, "pattern") {
                    let pattern = if pattern.kind() == "mut_pattern" { named_children(pattern).into_iter().next().unwrap_or(pattern) } else { pattern };
                    if pattern.kind() == "identifier" {
                        out.push(Decl { name: text(pattern, src).to_owned(), ty: field(stmt, "type").map(|t| text(t, src).to_owned()), value: field(stmt, "value"), constructs: false });
                    } else {
                        for name in identifiers(pattern, src) {
                            out.push(Decl { name, ty: None, value: None, constructs: false });
                        }
                    }
                }
            }
        }
        Family::Cpp => {
            if matches!(stmt.kind(), "declaration" | "field_declaration") {
                let ty = field(stmt, "type").map(|t| text(t, src).to_owned());
                let mut cursor = stmt.walk();
                for declarator in stmt.children_by_field_name("declarator", &mut cursor) {
                    if cpp_function_pointer(declarator) {
                        if let Some(name) = cpp_declared_name(declarator, src) {
                            out.push(Decl { name, ty: None, value: None, constructs: false });
                        }
                        continue;
                    }
                    if declarator.kind() == "function_declarator" {
                        // `Slice input(rep_);` in a function body reads as a function declaration;
                        // a block-scope function declaration is (almost) never written: it is a constructed variable
                        let in_body = stmt.parent().is_some_and(|p| p.kind() == "compound_statement");
                        // every "parameter" unnamed: a value (`rep`), a call (`F()`), a construction
                        let simple_args = declarator.child_by_field_name("parameters").is_some_and(|ps| {
                            let all = named_children(ps);
                            !all.is_empty() && all.iter().all(|p| {
                                p.kind() == "parameter_declaration"
                                    && p.child_by_field_name("declarator").is_none_or(|d| d.kind() == "abstract_function_declarator")
                                    && p.child_by_field_name("type").is_some_and(|t| matches!(t.kind(), "type_identifier" | "qualified_identifier"))
                            })
                        });
                        let class_type = stmt.child_by_field_name("type").is_some_and(|t| matches!(t.kind(), "type_identifier" | "qualified_identifier" | "template_type"));
                        if in_body && simple_args && class_type {
                            if let Some(name) = declarator.child_by_field_name("declarator").filter(|n| n.kind() == "identifier") {
                                out.push(Decl { name: text(name, src).to_owned(), ty: ty.clone(), value: None, constructs: true });
                            }
                        }
                        continue;
                    }
                    let Some(name) = simple_name(declarator) else { continue };
                    let value = (declarator.kind() == "init_declarator").then(|| field(declarator, "value")).flatten();
                    let constructs = value.is_some_and(|v| matches!(v.kind(), "argument_list" | "initializer_list"));
                    let auto = ty.as_deref().is_some_and(|t| t.trim_start_matches("const ").starts_with("auto"));
                    out.push(Decl { name, ty: (!auto).then(|| ty.clone()).flatten(), value: if constructs { None } else { value }, constructs });
                }
            }
        }
        Family::Java | Family::CSharp | Family::Kotlin => {}
        Family::Go => match stmt.kind() {
            "short_var_declaration" => {
                let (Some(left), Some(right)) = (field(stmt, "left"), field(stmt, "right")) else { return out };
                let (names, values) = (named_children(left), named_children(right));
                for (i, name) in names.iter().enumerate() {
                    let value = (names.len() == values.len()).then(|| values[i]);
                    out.push(Decl { name: text(*name, src).to_owned(), ty: None, value, constructs: false });
                }
            }
            "const_declaration" => {
                // (a constant without a value repeats the line above, its type too)
                let mut above: Option<String> = None;
                for spec in named_children(stmt).into_iter().filter(|c| c.kind() == "const_spec") {
                    let value = field(spec, "value");
                    if value.is_some() {
                        above = field(spec, "type").map(|t| text(t, src).to_owned());
                    }
                    let values = value.map(named_children).unwrap_or_default();
                    let mut cursor = spec.walk();
                    let names: Vec<Node> = spec.children_by_field_name("name", &mut cursor).filter(|n| n.kind() == "identifier").collect();
                    for (i, name) in names.iter().enumerate() {
                        out.push(Decl { name: text(*name, src).to_owned(), ty: above.clone(), value: (values.len() == names.len()).then(|| values[i]), constructs: false });
                    }
                }
            }
            "var_declaration" => {
                // (`var ( … )` holds a list of them)
                let specs = named_children(stmt).into_iter().flat_map(|c| if c.kind() == "var_spec_list" { named_children(c) } else { vec![c] });
                for spec in specs.filter(|c| c.kind() == "var_spec") {
                    let ty = field(spec, "type").map(|t| text(t, src).to_owned());
                    let mut cursor = spec.walk();
                    let names: Vec<Node> = spec.children_by_field_name("name", &mut cursor).collect();
                    let values = field(spec, "value").map(named_children).unwrap_or_default();
                    for (i, name) in names.iter().enumerate() {
                        out.push(Decl { name: text(*name, src).to_owned(), ty: ty.clone(), value: (values.len() == names.len()).then(|| values[i]), constructs: false });
                    }
                }
            }
            _ => {}
        },
    }
    out
}

/// the type of a Go result, named (`c *Command`) or not (`*Command`).
pub(super) fn go_result_type(text: &str) -> &str {
    let text = text.trim();
    match text.split_once(' ') {
        Some((name, rest)) if name.chars().all(|c| c.is_alphanumeric() || c == '_') && !matches!(name, "map" | "chan" | "func") => rest.trim(),
        _ => text,
    }
}

pub(super) fn identifiers(node: Node, src: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![node];
    while let Some(n) = stack.pop() {
        if matches!(n.kind(), "identifier" | "shorthand_property_identifier_pattern" | "shorthand_field_identifier") {
            out.push(text(n, src).to_owned());
        }
        // source order: positions matter (lambda and closure parameters, tuple patterns)
        stack.extend(named_children(n).into_iter().rev());
    }
    out
}

/// The parameters a function or lambda declares (`self`/`this` excluded).
pub(super) fn params<'t>(f: Family, func: Node<'t>, src: &[u8]) -> Vec<Decl<'t>> {
    let mut out = Vec::new();
    let field = |n: Node<'t>, name: &str| n.child_by_field_name(name);
    let list = match f {
        Family::Cpp => {
            let mut declarator = field(func, "declarator");
            while let Some(d) = declarator {
                if d.kind() == "function_declarator" || d.kind() == "abstract_function_declarator" {
                    break;
                }
                declarator = field(d, "declarator");
            }
            declarator.and_then(|d| field(d, "parameters"))
        }
        _ => field(func, "parameters"),
    };
    let mut lists: Vec<Node> = list.into_iter().collect();
    if f == Family::Go {
        if let Some(receiver) = field(func, "receiver") {
            lists.push(receiver);
        }
        // named results (`func f() (c *Command, err error)`) are locals of the body
        if let Some(result) = field(func, "result").filter(|r| r.kind() == "parameter_list") {
            lists.push(result);
        }
    }
    for list in lists {
        // `x => …` (TS arrow): the parameter list is the bare identifier
        if list.kind() == "identifier" {
            out.push(Decl { name: text(list, src).to_owned(), ty: None, value: None, constructs: false });
            continue;
        }
        for p in named_children(list) {
            match f {
                Family::Rust => {
                    if p.kind() == "parameter" {
                        let pattern = field(p, "pattern");
                        let ty = field(p, "type").map(|t| text(t, src).to_owned());
                        match pattern {
                            Some(pat) if pat.kind() == "identifier" => out.push(Decl { name: text(pat, src).to_owned(), ty, value: None, constructs: false }),
                            Some(pat) => out.extend(identifiers(pat, src).into_iter().map(|name| Decl { name, ty: None, value: None, constructs: false })),
                            None => {}
                        }
                    } else if p.kind() == "closure_parameters" || p.kind() == "identifier" {
                        out.extend(identifiers(p, src).into_iter().map(|name| Decl { name, ty: None, value: None, constructs: false }));
                    } else if p.kind() != "self_parameter" {
                        out.extend(identifiers(p, src).into_iter().map(|name| Decl { name, ty: None, value: None, constructs: false }));
                    }
                }
                Family::Cpp => {
                    if matches!(p.kind(), "parameter_declaration" | "optional_parameter_declaration") {
                        // (a pointer or reference to a function, `int (*cb)(int)`, has no type read here)
                        let through = field(p, "declarator").is_some_and(cpp_function_pointer);
                        if let Some(name) = field(p, "declarator").and_then(|d| cpp_declared_name(d, src)) {
                            out.push(Decl { name, ty: field(p, "type").map(|t| text(t, src).to_owned()).filter(|_| !through), value: None, constructs: false });
                        }
                    }
                }
                Family::Java | Family::CSharp | Family::Kotlin => {}
                Family::Go => {
                    if p.kind() == "parameter_declaration" || p.kind() == "variadic_parameter_declaration" {
                        // `xs ...T` is a `[]T` in the body
                        let variadic = p.kind() == "variadic_parameter_declaration";
                        let ty = field(p, "type").map(|t| if variadic { format!("[]{}", text(t, src)) } else { text(t, src).to_owned() });
                        let mut cursor = p.walk();
                        for name in p.children_by_field_name("name", &mut cursor) {
                            out.push(Decl { name: text(name, src).to_owned(), ty: ty.clone(), value: None, constructs: false });
                        }
                    }
                }
            }
        }
    }
    if f == Family::Rust && func.kind() == "closure_expression" && out.is_empty() {
        if let Some(p) = field(func, "parameters") {
            out.extend(identifiers(p, src).into_iter().map(|name| Decl { name, ty: None, value: None, constructs: false }));
        }
    }
    out
}

pub(super) fn fields<'t>(f: Family, class: Node<'t>, src: &[u8]) -> Vec<Decl<'t>> {
    let mut out = Vec::new();
    let body = match f {
        Family::Go => class.child_by_field_name("type").and_then(|t| named_children(t).into_iter().find(|c| c.kind() == "field_declaration_list")),
        _ => class.child_by_field_name("body"),
    };
    let Some(body) = body else { return out };
    for member in named_children(body) {
        match (f, member.kind()) {
            (Family::Rust, "field_declaration") | (Family::Go, "field_declaration") => {
                let ty = member.child_by_field_name("type").map(|t| text(t, src).to_owned());
                let mut cursor = member.walk();
                let before = out.len();
                for name in member.children_by_field_name("name", &mut cursor) {
                    out.push(Decl { name: text(name, src).to_owned(), ty: ty.clone(), value: None, constructs: false });
                }
                // an embedded Go field (`*lib.Node`) is named after its type
                if let (Family::Go, true, Some(written)) = (f, out.len() == before, &ty) {
                    let name = written.trim_start_matches('*').split('[').next().unwrap_or("").rsplit('.').next().unwrap_or("").trim();
                    out.push(Decl { name: name.to_owned(), ty: ty.clone(), value: None, constructs: false });
                }
            }
            _ => out.extend(decls(f, member, src)),
        }
    }
    out
}

/// the token tree `{ … }` of a `select!` rewritten with the same length: each branch
/// `PAT = FUT [, if COND] => { BODY }[,]` becomes `if let PAT = FUT [&& COND] { BODY }` (`if let ` written into the
/// indentation before `PAT`, which must be at least 7 blanks on its own line), `else => { … }` a block, `biased;`
/// kept. None when a branch has another form (an expression body, no room for `if let `).
pub(super) fn rewrite_select(src: &[u8], open: usize, close: usize) -> Option<Vec<u8>> {
    let mut out = src.get(open..close)?.to_vec();
    let n = out.len();
    if n < 2 {
        return None;
    }
    out[0] = b'{';
    out[n - 1] = b'}';
    // the depth-0 positions of the tree's content, strings and char literals skipped
    let mut top = vec![false; n];
    let (mut depth, mut i) = (0i32, 1usize);
    while i < n - 1 {
        match out[i] {
            b'"' => {
                i += 1;
                while i < n - 1 && out[i] != b'"' {
                    i += if out[i] == b'\\' { 2 } else { 1 };
                }
            }
            b'\'' if out.get(i + 2) == Some(&b'\'') || (out.get(i + 1) == Some(&b'\\') && out.get(i + 3) == Some(&b'\'')) => {
                i += if out[i + 1] == b'\\' { 3 } else { 2 };
            }
            b'(' | b'[' | b'{' => {
                top[i] = depth == 0;
                depth += 1;
            }
            b')' | b']' | b'}' => {
                depth -= 1;
                top[i] = depth == 0;
            }
            _ => top[i] = depth == 0,
        }
        i += 1;
    }
    if depth != 0 {
        return None;
    }
    let blank = |b: u8| b == b' ' || b == b'\t' || b == b'\n' || b == b'\r';
    let mut pos = 1;
    loop {
        while pos < n - 1 && blank(out[pos]) {
            pos += 1;
        }
        if pos >= n - 1 {
            break;
        }
        if out[pos..].starts_with(b"biased") {
            pos = (pos..n - 1).find(|&j| out[j] == b';')? + 1;
            continue;
        }
        let arrow = (pos..n - 2).find(|&j| top[j] && out[j] == b'=' && out[j + 1] == b'>')?;
        if out[pos..].starts_with(b"else") && out[pos + 4..arrow].iter().all(|b| blank(*b)) {
            out[pos..pos + 4].copy_from_slice(b"    ");
        } else {
            let eq = (pos..arrow).find(|&j| top[j] && out[j] == b'=' && !matches!(out[j + 1], b'=' | b'>') && !matches!(out[j - 1], b'=' | b'!' | b'<' | b'>'))?;
            // `if let ` in the indentation before the pattern
            let line_start = out[..pos].iter().rposition(|b| *b == b'\n').map_or(0, |j| j + 1);
            if line_start == 0 || pos - line_start < 7 || !out[line_start..pos].iter().all(|b| *b == b' ' || *b == b'\t') {
                return None;
            }
            out[pos - 7..pos].copy_from_slice(b"if let ");
            // a precondition `, if COND` becomes `&& COND`
            if let Some(comma) = (eq..arrow).find(|&j| top[j] && out[j] == b',') {
                let k = (comma + 1..arrow).find(|&j| !blank(out[j]))?;
                if !out[k..].starts_with(b"if") || k + 2 > arrow {
                    return None;
                }
                out[comma] = b'&';
                out[k] = b'&';
                out[k + 1] = b' ';
            }
        }
        out[arrow] = b' ';
        out[arrow + 1] = b' ';
        let mut j = arrow + 2;
        while j < n - 1 && blank(out[j]) {
            j += 1;
        }
        // an expression body `=> e,` becomes the block ` { e }` (`=>` → ` {`, `,` → `}`)
        if j < n - 1 && out[j] != b'{' {
            let comma = (j..n - 1).find(|&k| top[k] && out[k] == b',')?;
            out[arrow + 1] = b'{';
            out[comma] = b'}';
            pos = comma + 1;
            continue;
        }
        if j >= n - 1 || out[j] != b'{' {
            return None;
        }
        // the matching brace of the body: the next brace back at depth 0
        let k = (j + 1..n - 1).find(|&k| top[k] && out[k] == b'}')?;
        pos = k + 1;
        while pos < n - 1 && blank(out[pos]) {
            pos += 1;
        }
        if pos < n - 1 && out[pos] == b',' {
            out[pos] = b' ';
            pos += 1;
        }
    }
    Some(out)
}

/// the field sigils of the logging macros (`warn!(%error, ?id, n = %v, …)`): a `%` or `?` where a
/// value starts (after `(`, `[`, `,` or an assignment `=`) is no Rust and becomes a space; strings are skipped.
pub(super) fn blank_field_sigils(bytes: &mut [u8], from: usize, to: usize) {
    let mut i = from;
    let mut expect_value = true;
    while i < to {
        match bytes[i] {
            b'"' => {
                i += 1;
                while i < to && bytes[i] != b'"' {
                    i += if bytes[i] == b'\\' { 2 } else { 1 };
                }
                expect_value = false;
            }
            b'%' | b'?' if expect_value => bytes[i] = b' ',
            b'(' | b'[' | b',' => expect_value = true,
            b'=' if i > from && !matches!(bytes[i - 1], b'=' | b'!' | b'<' | b'>') && bytes.get(i + 1) != Some(&b'=') && bytes.get(i + 1) != Some(&b'>') => expect_value = true,
            b if b.is_ascii_whitespace() => {}
            _ => expect_value = false,
        }
        i += 1;
    }
}

/// inside a `json!` argument, object braces become brackets and each key with its `:` becomes
/// spaces (`"k":`, `ident:`, comments before it; same length, newlines kept); strings, char literals and comments
/// are never read as syntax. A brace where a value is expected (after `(`, `,`, `[` or a key) opens an object; any
/// other brace opens a Rust block (`if c { … } else { … }`, closures), kept as written with everything inside it.
pub(super) fn blank_json_keys(bytes: &mut [u8], from: usize, to: usize) {
    #[derive(PartialEq)]
    enum Open {
        /// a JSON object, with the start of its current entry
        Object(usize),
        Block,
        Group,
    }
    let mut stack: Vec<Open> = Vec::new();
    let mut expect_value = true;
    let mut i = from;
    while i < to {
        let in_block = stack.iter().any(|o| *o == Open::Block);
        match bytes[i] {
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                while i < to && bytes[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < to && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i += 2;
                continue;
            }
            b'"' => {
                i += 1;
                while i < to && bytes[i] != b'"' {
                    i += if bytes[i] == b'\\' { 2 } else { 1 };
                }
                expect_value = false;
            }
            b'\'' if bytes.get(i + 2) == Some(&b'\'') || (bytes.get(i + 1) == Some(&b'\\') && bytes[i + 2..to.min(i + 12)].contains(&b'\'')) => {
                i += 1;
                while i < to && bytes[i] != b'\'' {
                    i += if bytes[i] == b'\\' { 2 } else { 1 };
                }
                expect_value = false;
            }
            b'{' => {
                if !in_block && expect_value {
                    bytes[i] = b'[';
                    stack.push(Open::Object(i + 1));
                } else {
                    stack.push(Open::Block);
                }
                expect_value = true;
            }
            b'}' => {
                if let Some(Open::Object(_)) = stack.pop() {
                    bytes[i] = b']';
                }
                expect_value = false;
            }
            b'(' | b'[' => {
                stack.push(Open::Group);
                expect_value = true;
            }
            b')' | b']' => {
                stack.pop();
                expect_value = false;
            }
            b',' => {
                if let Some(Open::Object(start)) = stack.last_mut() {
                    *start = i + 1;
                }
                expect_value = true;
            }
            b':' if bytes.get(i + 1) == Some(&b':') => {
                i += 2;
                expect_value = false;
                continue;
            }
            b':' => {
                if let (false, Some(Open::Object(start))) = (in_block, stack.last()) {
                    for b in &mut bytes[*start..=i] {
                        if *b != b'\n' {
                            *b = b' ';
                        }
                    }
                }
                expect_value = true;
            }
            b if b.is_ascii_whitespace() => {}
            _ => expect_value = false,
        }
        i += 1;
    }
}



/// the empty value of a dynamic language.
pub(super) fn is_empty_literal(t: &str) -> bool {
    matches!(t.trim(), "None" | "null" | "undefined" | "nil")
}


/// The class declaration node of a type fact.
pub(super) fn class_at<'t>(f: Family, root: Node<'t>, src: &[u8], t: &TypeFact) -> Option<Node<'t>> {
    let syntax = syntax(f);
    let mut best: Option<Node<'t>> = None;
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        let row = n.start_position().row + 1;
        let end = n.end_position().row + 1;
        if t.line_start > 0 && (row > t.line_start || end < t.line_start) {
            continue;
        }
        if syntax.classes.contains(&n.kind()) {
            let name = n.child_by_field_name("name").or_else(|| named_children(n).into_iter().find(|c| matches!(c.kind(), "type_identifier" | "identifier")));
            // `struct TableBuilder::Rep { … }` names the class by a qualified identifier
            if name.is_some_and(|nm| text(nm, src).rsplit("::").next() == Some(t.name.as_str())) && n.child_by_field_name("body").or_else(|| n.child_by_field_name("type")).or_else(|| named_children(n).into_iter().find(|c| c.kind() == "class_body")).is_some() {
                best = Some(n);
            }
        }
        stack.extend(named_children(n));
    }
    best
}

/// The callee text without argument lists and generic arguments: `a.b(x).c::<T>` → `a.b.c`.
/// `text` split at the top-level `sep` (outside `<>`, `()`, `[]`).
/// The function item that starts at a 1-based line.
pub(super) fn function_at_line(root: Node, line: usize) -> Option<Node> {
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        if n.start_position().row + 1 > line || n.end_position().row + 1 < line {
            continue;
        }
        if matches!(n.kind(), "function_item" | "function_signature_item" | "function_definition") && n.start_position().row + 1 == line {
            return Some(n);
        }
        if n.kind() == "decorated_definition" && n.start_position().row + 1 == line {
            return n.child_by_field_name("definition");
        }
        stack.extend(named_children(n));
    }
    None
}

/// The argument types written in a `Fn(A, B) -> R` / `FnMut(…)` / `FnOnce(…)` bound.
pub(super) fn fn_args(bound: &str) -> Option<Vec<String>> {
    let bound = bound.trim();
    // `fn(A, B)` function pointers too
    let rest = ["FnOnce", "FnMut", "Fn", "fn"].iter().find_map(|f| bound.strip_prefix(f))?.trim_start();
    let inner = rest.strip_prefix('(')?;
    let mut depth = 1i32;
    let mut end = None;
    for (k, c) in inner.char_indices() {
        match c {
            '(' | '<' | '[' => depth += 1,
            ')' | '>' | ']' => {
                depth -= 1;
                if depth == 0 {
                    end = Some(k);
                    break;
                }
            }
            _ => {}
        }
    }
    let args = &inner[..end?];
    Some(split_top(args, ',').into_iter().map(|a| a.trim().to_owned()).filter(|a| !a.is_empty()).collect())
}

pub(super) fn split_top(text: &str, sep: char) -> Vec<String> {
    let (mut depth, mut out, mut current) = (0i32, Vec::new(), String::new());
    for c in text.chars() {
        match c {
            '<' | '(' | '[' => depth += 1,
            '>' | ')' | ']' => depth -= 1,
            _ => {}
        }
        if c == sep && depth == 0 {
            out.push(std::mem::take(&mut current));
        } else {
            current.push(c);
        }
    }
    out.push(current);
    out
}

pub(super) fn strip_groups(callee: &str) -> String {
    let mut out = String::new();
    let mut depth = 0i32;
    for c in callee.chars() {
        match c {
            '(' | '<' | '[' => depth += 1,
            ')' | '>' | ']' if depth > 0 => depth -= 1,
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    out.replace("::.", ".").trim_end_matches("::").to_owned()
}

/// A site's call node: on its line, with its column when the site has one, named like the site's callee.
/// The call nodes a site stands for: one, or several written identically on its line.
pub(super) fn locate<'t>(f: Family, root: Node<'t>, src: &[u8], site: &Value) -> Vec<Node<'t>> {
    let Some(line) = site["line"].as_u64().map(|l| l as usize) else { return Vec::new() };
    let column = site["column"].as_u64().map(|c| c as usize);
    let callee = site["callee"].as_str().unwrap_or("");
    // (`<-c` receives in Go: no group opens there)
    let stripped = if f == Family::Go { strip_groups(&callee.replace("<-", "")) } else { strip_groups(callee) };
    let wanted = last_identifier(stripped.trim_end_matches(['!', '>']));
    let squash = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
    let callee_squashed = squash(callee);
    let syntax = syntax(f);
    let mut hits: Vec<Node<'t>> = Vec::new();
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        let (start, end) = (n.start_position().row + 1, n.end_position().row + 1);
        if start > line || end < line {
            continue;
        }
        // a chain `a\n    .m()` may be reported at the line of its called name
        let name_row = || {
            let mut leaf = n.child_by_field_name("function").or_else(|| n.child_by_field_name("name"))?;
            while let Some(last) = named_children(leaf).into_iter().last() {
                leaf = last;
            }
            Some(leaf.start_position().row + 1)
        };
        if (start == line || start < line && name_row() == Some(line)) && syntax.calls.contains(&n.kind()) {
            if let Some(shape) = shape(f, n, src) {
                let name = match &shape {
                    Shape::Method { name, .. } | Shape::Free { name, .. } | Shape::Path { name, .. } => name.clone(),
                    Shape::New { ty, .. } => parse_type(ty).map(|t| t.name).unwrap_or_default(),
                };
                if name == wanted || last_identifier(&name) == wanted {
                    hits.push(n);
                }
            }
        }
        stack.extend(named_children(n));
    }
    if hits.len() > 1 {
        // the site's byte range, then its column (0- or 1-based depending on the parser)
        if let Some(start) = site["startByte"].as_u64().map(|b| b as usize) {
            let at: Vec<Node> = hits.iter().copied().filter(|n| n.start_byte() == start || n.start_byte() + 1 == start).collect();
            if at.len() == 1 {
                return at;
            }
        }
        if let Some(column) = column {
            for base in [0, 1] {
                let at: Vec<Node> = hits.iter().copied().filter(|n| n.start_position().column + base == column).collect();
                if at.len() == 1 {
                    return at;
                }
                // calls of one chain start together (`new B().f(x).f(y)`): their end tells them apart
                if at.len() > 1 {
                    let end_line = site["endLine"].as_u64().map(|l| l as usize);
                    if let Some(end_column) = site["endColumn"].as_u64().map(|c| c as usize) {
                        let ended: Vec<Node> = at.iter().copied().filter(|n| end_line.is_none_or(|l| n.end_position().row + 1 == l)
                            && n.end_position().column + base == end_column).collect();
                        if ended.len() == 1 {
                            return ended;
                        }
                    }
                }
            }
        }
        // the callee text as written (Rust sites keep the whole chain)
        let exact: Vec<Node> = hits.iter().copied().filter(|n| {
            let callee_node = n.child_by_field_name("function").or_else(|| named_children(*n).into_iter().next());
            callee_node.is_some_and(|c| squash(text(c, src)) == callee_squashed)
        }).collect();
        // calls written identically on the line (`n.p.get("a") … n.p.get("b")`) are all returned:
        // the site is decided only when every one of them gets the same decision
        return exact;
    }
    hits.pop().into_iter().collect()
}

/// The enclosing named function of a node, and the owner type it declares (out-of-line C++ method, fixture body,
/// nearest class).
pub(super) fn function_owner(f: Family, call: Node, src: &[u8]) -> Option<String> {
    let syntax = syntax(f);
    let mut n = call;
    let mut function: Option<Node> = None;
    while let Some(parent) = n.parent() {
        if function.is_none() && syntax.functions.contains(&parent.kind()) {
            function = Some(parent);
            if f == Family::Cpp {
                let mut declarator = parent.child_by_field_name("declarator");
                while let Some(d) = declarator {
                    if d.kind() == "function_declarator" {
                        break;
                    }
                    declarator = d.child_by_field_name("declarator");
                }
                if let Some(d) = declarator {
                    let callee = d.child_by_field_name("declarator");
                    if let Some(c) = callee {
                        let name = text(c, src);
                        if syntax.fixture_macros.contains(&name) {
                            let first = d.child_by_field_name("parameters").and_then(|p| named_children(p).into_iter().next());
                            return first.map(|p| text(p, src).trim().to_owned()).filter(|s| !s.is_empty());
                        }
                        if c.kind() == "qualified_identifier" {
                            // `SkipList<K, C>::Iterator::Next`: the innermost scope is the class
                            let mut q = c;
                            while let Some(inner) = q.child_by_field_name("name").filter(|n| n.kind() == "qualified_identifier") {
                                q = inner;
                            }
                            let scope = q.child_by_field_name("scope").map(|s| text(s, src))?;
                            return parse_type(&strip_groups(scope)).map(|t| t.name);
                        }
                    }
                }
            }
            if f == Family::Go {
                let receiver = parent.child_by_field_name("receiver");
                if let Some(r) = receiver {
                    let p = params(f, parent, src);
                    let _ = r;
                    return p.last().and_then(|d| d.ty.as_deref().and_then(parse_type)).map(|t| t.name);
                }
            }
        }
        if syntax.classes.contains(&parent.kind()) {
            let name = parent.child_by_field_name("name").or_else(|| named_children(parent).into_iter().find(|c| matches!(c.kind(), "type_identifier" | "identifier")));
            return name.map(|nm| text(nm, src).to_owned());
        }
        if f == Family::Rust && parent.kind() == "impl_item" {
            return parent.child_by_field_name("type").and_then(|t| parse_type(text(t, src))).map(|t| t.name);
        }
        n = parent;
    }
    None
}
