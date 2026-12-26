// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! TypeScript-specific physical evidence, independent of the shared legacy IR.
use codegraph::PropertyMap;
use serde_json::Value;
use tree_sitter::Node;

#[derive(Clone, Debug)]
pub struct SourceRange {
    pub start: usize,
    pub end: usize,
    pub line: usize,
    pub end_line: usize,
    pub column: usize,
    pub end_column: usize,
}

impl SourceRange {
    pub fn from_offsets(source: &str, start: usize, end: usize) -> Self {
        fn position(source: &str, byte: usize) -> (usize, usize) {
            let raw = &source.as_bytes()[..byte];
            (raw.iter().filter(|b| **b == b'\n').count() + 1,
                raw.iter().rposition(|b| *b == b'\n').map_or(byte + 1, |at| byte - at))
        }
        let (line, column) = position(source, start);
        let (end_line, end_column) = position(source, end);
        Self { start, end, line, end_line, column, end_column }
    }
    pub fn declaration(node: Node) -> Self {
        let mut range = Self::from_node(node);
        // statement_block's optional automatic semicolon keeps
        // a following comment inside the node; end on the last real token instead.
        let mut last = node;
        loop {
            let mut cursor = last.walk();
            let child = last
                .children(&mut cursor)
                .filter(|child| !child.is_extra() && child.end_byte() > child.start_byte())
                .last();
            match child {
                Some(child) => last = child,
                None => break,
            }
        }
        range.end = last.end_byte();
        range.end_line = last.end_position().row + 1;
        range.end_column = last.end_position().column + 1;
        if node.kind() == "method_definition" {
            let mut previous = node.prev_named_sibling();
            while let Some(sibling) =
                previous.filter(|s| matches!(s.kind(), "decorator" | "comment"))
            {
                if sibling.kind() == "decorator" {
                    range.start = sibling.start_byte();
                    range.line = sibling.start_position().row + 1;
                    range.column = sibling.start_position().column + 1;
                }
                previous = sibling.prev_named_sibling();
            }
        }
        if matches!(
            node.kind(),
            "function_declaration"
                | "generator_function_declaration"
                | "function_expression"
                | "generator_function"
                | "class_declaration"
                | "abstract_class_declaration"
                | "class"
                | "enum_declaration"
        ) {
            let mut parent = node.parent();
            while let Some(wrapper) = parent.filter(|parent| {
                matches!(parent.kind(), "export_statement" | "ambient_declaration")
            }) {
                range.start = wrapper.start_byte();
                range.line = wrapper.start_position().row + 1;
                range.column = wrapper.start_position().column + 1;
                parent = wrapper.parent();
            }
        }
        range
    }

    pub fn from_node(node: Node) -> Self {
        Self {
            start: node.start_byte(),
            end: node.end_byte(),
            line: node.start_position().row + 1,
            end_line: node.end_position().row + 1,
            column: node.start_position().column + 1,
            end_column: node.end_position().column + 1,
        }
    }
}

#[derive(Clone, Debug)]
pub struct FunctionEvidence {
    /// (element, decorator as written) of the function and its parameters
    pub annotation_uses: Vec<(String, String)>,
    pub body: Option<SourceRange>,
    pub range: SourceRange,
    pub owner: Option<usize>,
    pub binding_name: Option<String>,
    pub binding_scope: Option<SourceRange>,
    pub self_name: Option<String>,
    pub class_start: Option<usize>,
    pub this_context: Option<(usize, bool)>,
    pub method_static: bool,
    pub callable_method: bool,
    /// callee of the call this function is a direct argument of.
    pub callback_of: Option<String>,
    /// first argument of that call when it is a literal title.
    pub test_title: Option<String>,
    /// the name taken from a member assignment or an object-literal key; such a function is a
    /// property of an object, never a binding of its scope.
    pub assigned_name: Option<String>,
    /// `owner.name` of a function assigned to a member (`app.engine`, `A.m`).
    pub assigned_qualified: Option<String>,
    /// the member the function is assigned to as written (`app.engine`, `A.prototype.m`).
    pub assigned_to: Option<String>,
    /// `X` when `this` here is the receiver of a function assigned to `X.prototype.m` (the function
    /// itself or an arrow function inside it).
    pub prototype_this: Option<String>,
    /// `X` when this function is declared `function X(…)` or `var|let|const X = function (…)`.
    pub constructor_name: Option<String>,
    /// the `constructor_name` of the nearest non-arrow function (this one or the one an arrow
    /// function is in): `this` there is an `X` when the file makes `X` a constructor.
    pub constructor_this: Option<String>,
    /// `(X, end)` when this function is the value of `this.n = …`, a top-level statement of
    /// the body of the constructor candidate `X` ending at byte `end`.
    pub own_member: Option<(String, usize)>,
}

/// Jest/Vitest role of a callback from its callee: `test_case`, `suite` or
/// `hook`, and whether the form is parameterized (`each`). Aliases, wrappers, `test.extend`,
/// computed or conditional callees are not recognized.
pub fn test_framework_role(callee: &str) -> Option<(&'static str, bool)> {
    let mut parts = callee.split('.');
    let role = match parts.next()? {
        "it" | "test" | "fit" | "xit" | "xtest" => "test_case",
        "describe" | "fdescribe" | "xdescribe" | "suite" => "suite",
        "beforeEach" | "afterEach" | "beforeAll" | "afterAll" => "hook",
        _ => return None,
    };
    let mut each = false;
    for modifier in parts {
        match modifier {
            "only" | "skip" | "todo" | "concurrent" | "sequential" | "fails" | "failing"
                if role != "hook" => {}
            "each" if role != "hook" => each = true,
            _ => return None,
        }
    }
    Some((role, each))
}

/// callee and literal title of the call `node` is a direct argument of.
fn callback_site(node: Node, source: &[u8]) -> (Option<String>, Option<String>) {
    let Some(arguments) = node.parent().filter(|parent| parent.kind() == "arguments") else {
        return (None, None);
    };
    let Some(call) = arguments.parent().filter(|parent| parent.kind() == "call_expression") else {
        return (None, None);
    };
    let Some(mut callee) = call.child_by_field_name("function") else {
        return (None, None);
    };
    // `it.each(table)(title, fn)`: the role belongs to the inner callee
    if callee.kind() == "call_expression" {
        match callee.child_by_field_name("function") {
            Some(inner) => callee = inner,
            None => return (None, None),
        }
    }
    let text: String = callee
        .utf8_text(source)
        .unwrap_or("")
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    if text.is_empty() || text.chars().count() > 120 {
        return (None, None);
    }
    let title = arguments
        .named_child(0)
        .filter(|first| first.id() != node.id())
        .filter(|first| {
            first.kind() == "string"
                || (first.kind() == "template_string" && {
                    let mut cursor = first.walk();
                    let literal = !first
                        .named_children(&mut cursor)
                        .any(|child| child.kind() == "template_substitution");
                    literal
                })
        })
        .and_then(|first| first.utf8_text(source).ok())
        .map(|raw| raw.get(1..raw.len().saturating_sub(1)).unwrap_or("").to_owned())
        .filter(|title| title.chars().count() <= 200);
    (Some(text), title)
}

#[derive(Clone, Debug)]
pub struct ClassEvidence {
    /// (element, decorator as written) of the class and its fields
    pub annotation_uses: Vec<(String, String)>,
    pub body: Option<SourceRange>,
    pub range: SourceRange,
    pub binding_scope: SourceRange,
    pub binding_name: Option<String>,
    pub self_name: Option<String>,
    /// every member name the class body declares (methods, fields, accessors, signatures,
    /// constructor parameter properties)
    pub member_names: Vec<String>,
    /// the names of the overload signatures (`m(a: A): R;` without a body, not abstract)
    pub overload_names: Vec<String>,
}

impl ClassEvidence {
    pub fn from_node(node: Node, source: &[u8]) -> Self {
        let name = node
            .child_by_field_name("name")
            .and_then(|name| name.utf8_text(source).ok())
            .map(str::to_owned);
        let binding_name = if matches!(
            node.kind(),
            "class_declaration" | "abstract_class_declaration"
        ) {
            name.clone()
        } else {
            None
        };
        let mut member_names = Vec::new();
        let mut overload_names = Vec::new();
        if let Some(body) = node.child_by_field_name("body") {
            let mut cursor = body.walk();
            for member in body.named_children(&mut cursor) {
                if let Some(n) = member.child_by_field_name("name").and_then(|n| n.utf8_text(source).ok()) {
                    match member.kind() {
                        "method_signature" => overload_names.push(n.to_owned()),
                        _ => member_names.push(n.to_owned()),
                    }
                }
                // `constructor(private x: T)`: a parameter property
                if member.kind() == "method_definition" {
                    if let Some(parameters) = member.child_by_field_name("parameters") {
                        let mut c = parameters.walk();
                        for p in parameters.named_children(&mut c) {
                            let mut d = p.walk();
                            let property = p.named_children(&mut d).any(|x| matches!(x.kind(), "accessibility_modifier" | "override_modifier"))
                                || p.child(0).is_some_and(|x| x.kind() == "readonly");
                            if property {
                                if let Some(n) = p.child_by_field_name("pattern").and_then(|n| n.utf8_text(source).ok()) {
                                    member_names.push(n.to_owned());
                                }
                            }
                        }
                    }
                }
            }
        }
        Self {
            member_names,
            overload_names,
            annotation_uses: Vec::new(),
            body: node.child_by_field_name("body").map(SourceRange::from_node),
            range: SourceRange::declaration(node),
            binding_scope: binding_scope(node, false),
            binding_name,
            self_name: if matches!(
                node.kind(),
                "class" | "class_declaration" | "abstract_class_declaration"
            ) {
                name
            } else {
                None
            },
        }
    }
}

#[derive(Clone, Debug)]
pub struct CallEvidence {
    pub template_scope_blocked: bool,
    pub range: SourceRange,
    pub callee: SourceRange,
    pub owner: Option<usize>,
    pub raw_callee: String,
    pub kind: &'static str,
}

impl CallEvidence {
    pub fn id(&self, path: &std::path::Path) -> String {
        format!("{}:{}:{}", path.display(), self.range.start, self.range.end)
    }

    /// the line of the called name, when a chain over several lines starts above it.
    pub fn name_line(&self) -> Option<usize> {
        let named = self.raw_callee.ends_with(|c: char| c.is_alphanumeric() || c == '_' || c == '$');
        (named && self.callee.end_line != self.range.line).then_some(self.callee.end_line)
    }

    pub fn properties(&self, properties: PropertyMap) -> PropertyMap {
        let properties = match self.name_line() {
            Some(line) => properties.with("call_site_line", line as i64).with("call_site_start_line", self.range.line as i64),
            None => properties,
        };
        properties
            .with("call_site_kind", self.kind)
            .with("call_site_start_byte", self.range.start as i64)
            .with("call_site_end_byte", self.range.end as i64)
            .with("call_site_end_line", self.range.end_line as i64)
            .with("call_site_column", self.range.column as i64)
            .with("call_site_end_column", self.range.end_column as i64)
            .with("call_site_callee_start_byte", self.callee.start as i64)
            .with("call_site_callee_end_byte", self.callee.end as i64)
            .with("call_site_callee", self.raw_callee.clone())
    }

    pub fn unresolved(&self, value: &mut Value) {
        if self.template_scope_blocked {
            value["templateScopeBlocked"] = true.into();
        }
        if let Some(line) = self.name_line() {
            value["nameLine"] = line.into();
        }
        value["kind"] = self.kind.into();
        value["startByte"] = self.range.start.into();
        value["endByte"] = self.range.end.into();
        value["endLine"] = self.range.end_line.into();
        value["column"] = self.range.column.into();
        value["endColumn"] = self.range.end_column.into();
        value["calleeStartByte"] = self.callee.start.into();
        value["calleeEndByte"] = self.callee.end.into();
        value["rawCallee"] = self.raw_callee.clone().into();
    }
}

#[derive(Default)]
pub struct Evidence {
    pub embedded: Option<serde_json::Value>,
    pub module: crate::module_bindings::ModuleBindings,
    pub functions: Vec<FunctionEvidence>,
    pub classes: Vec<ClassEvidence>,
    pub calls: Vec<CallEvidence>,
    /// `const`/`let`/`var` of module scope whose value is not a function
    pub variables: Vec<ModuleVariable>,
    /// type aliases and interface method signatures, searchable but never resolution targets
    pub declarations: Vec<TypeDeclaration>,
    /// members assigned through `this.n = …` anywhere in the file (an own property hides the
    /// prototype's).
    pub this_members: std::collections::HashSet<String>,
    /// how many times the file assigns `this.n = …`, per `n`.
    pub this_member_counts: std::collections::HashMap<String, usize>,
    /// how the file writes `X.prototype`.
    pub prototypes: PrototypeFacts,
    /// `const x = new C(…)` bindings of the file.
    pub instances: Vec<InstanceBinding>,
    /// every other local binding (parameters, declarators, function, class and catch names) with
    /// its scope and start, to refuse an instance binding shadowed at a site.
    pub local_names: Vec<(String, SourceRange, usize)>,
}

/// `const name = new class_name(…)`, visible in `scope` after `start`.
#[derive(Clone, Debug)]
pub struct InstanceBinding {
    pub name: String,
    pub class_name: String,
    pub scope: SourceRange,
    pub start: usize,
}

/// the instance bindings and the other local bindings of the file.
pub fn instance_bindings(node: Node, source: &[u8], out: &mut Vec<InstanceBinding>, names: &mut Vec<(String, SourceRange, usize)>) {
    let text = |n: Node| n.utf8_text(source).ok().map(str::to_owned);
    match node.kind() {
        "variable_declarator" => {
            let keyword = node.parent().and_then(|d| d.child(0)).map(|k| k.kind().to_owned()).unwrap_or_default();
            let scope = binding_scope(node, keyword == "var");
            if let Some(name) = node.child_by_field_name("name") {
                let instance = (keyword == "const" && name.kind() == "identifier")
                    .then(|| node.child_by_field_name("value"))
                    .flatten()
                    .filter(|value| value.kind() == "new_expression")
                    .and_then(|value| value.child_by_field_name("constructor"))
                    .filter(|ctor| ctor.kind() == "identifier")
                    .and_then(text)
                    // `const x: C = …`
                    .or_else(|| {
                        (keyword == "const" && name.kind() == "identifier")
                            .then(|| annotated_class(node, source))
                            .flatten()
                    });
                match (instance, text(name)) {
                    (Some(class_name), Some(n)) => out.push(InstanceBinding { name: n, class_name, scope, start: node.start_byte() }),
                    _ => collect_pattern_names(name, source, &scope, names),
                }
            }
        }
        "required_parameter" | "optional_parameter" => {
            let scope = node.parent().and_then(|p| p.parent()).map(SourceRange::from_node);
            if let (Some(pattern), Some(scope)) = (node.child_by_field_name("pattern"), scope) {
                // a parameter `x: C` (not `this: C`, not a rest or destructuring pattern)
                match (pattern.kind() == "identifier").then(|| annotated_class(node, source)).flatten().zip(text(pattern)) {
                    Some((class_name, n)) => out.push(InstanceBinding { name: n, class_name, scope, start: node.start_byte() }),
                    None => collect_pattern_names(pattern, source, &scope, names),
                }
            }
        }
        "arrow_function" => {
            // `x => …`: a single identifier parameter
            if let Some(p) = node.child_by_field_name("parameter").filter(|p| p.kind() == "identifier") {
                if let Some(n) = text(p) {
                    names.push((n, SourceRange::from_node(node), p.start_byte()));
                }
            }
        }
        "identifier" if node.parent().is_some_and(|p| p.kind() == "formal_parameters") => {
            // JavaScript parameters are plain identifiers
            if let (Some(n), Some(scope)) = (text(node), node.parent().and_then(|p| p.parent()).map(SourceRange::from_node)) {
                names.push((n, scope, node.start_byte()));
            }
        }
        "function_declaration" | "generator_function_declaration" | "class_declaration" | "abstract_class_declaration" => {
            if let Some(n) = node.child_by_field_name("name").and_then(text) {
                names.push((n, binding_scope(node, false), node.start_byte()));
            }
        }
        "catch_clause" => {
            if let Some(p) = node.child_by_field_name("parameter") {
                collect_pattern_names(p, source, &SourceRange::from_node(node), names);
            }
        }
        // `for (const x of …)` binds `x` in the loop
        "for_in_statement" if node.child_by_field_name("kind").is_some() => {
            if let Some(left) = node.child_by_field_name("left") {
                collect_pattern_names(left, source, &SourceRange::from_node(node), names);
            }
        }
        // the name of a function or class expression is seen inside it
        "function_expression" | "generator_function" | "class" => {
            if let Some(n) = node.child_by_field_name("name").and_then(text) {
                names.push((n, SourceRange::from_node(node), node.start_byte()));
            }
        }
        // after `x instanceof C` the written type of `x` may be less precise than the tested one:
        // the scoped type flow decides
        "binary_expression" if node.child_by_field_name("operator").is_some_and(|o| o.kind() == "instanceof") => {
            if let Some(n) = node.child_by_field_name("left").filter(|l| l.kind() == "identifier").and_then(text) {
                let block = binding_scope(node, false);
                names.push((n, SourceRange { start: node.start_byte(), ..block }, node.start_byte()));
            }
        }
        _ => {}
    }
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        instance_bindings(child, source, out, names);
    }
}

/// the class name a declaration's type annotation writes (`: C`, `: C<…>`), never a type
/// parameter of an enclosing declaration.
fn annotated_class(node: Node, source: &[u8]) -> Option<String> {
    let annotation = node.child_by_field_name("type").filter(|t| t.kind() == "type_annotation")?;
    let mut written = annotation.named_child(0)?;
    if written.kind() == "generic_type" {
        written = written.child_by_field_name("name")?;
    }
    if written.kind() != "type_identifier" {
        return None;
    }
    let name = written.utf8_text(source).ok()?.to_owned();
    let mut current = node.parent();
    while let Some(scope) = current {
        if let Some(parameters) = scope.child_by_field_name("type_parameters") {
            let mut cursor = parameters.walk();
            let declared = parameters.named_children(&mut cursor).any(|p| {
                p.child_by_field_name("name").and_then(|n| n.utf8_text(source).ok()) == Some(name.as_str())
            });
            if declared {
                return None;
            }
        }
        current = scope.parent();
    }
    Some(name)
}

fn collect_pattern_names(pattern: Node, source: &[u8], scope: &SourceRange, names: &mut Vec<(String, SourceRange, usize)>) {
    if matches!(pattern.kind(), "identifier" | "shorthand_property_identifier_pattern") {
        if let Ok(n) = pattern.utf8_text(source) {
            names.push((n.to_owned(), scope.clone(), pattern.start_byte()));
        }
        return;
    }
    let mut cursor = pattern.walk();
    for child in pattern.named_children(&mut cursor) {
        if child.kind() != "type_annotation" {
            collect_pattern_names(child, source, scope, names);
        }
    }
}

impl Evidence {
    /// the class name of the instance binding `name` visible at byte `at` (innermost), unless a
    /// parameter or declaration of the same name inside its scope shadows it there.
    pub fn instance_class_at(&self, name: &str, at: usize) -> Option<&str> {
        let binding = self
            .instances
            .iter()
            .filter(|b| b.name == name && b.scope.contains(at) && b.start < at)
            .min_by_key(|b| b.scope.end - b.scope.start)?;
        let shadowed = self.local_names.iter().any(|(n, scope, start)| {
            n == name && scope.contains(at) && scope.start >= binding.scope.start && scope.end <= binding.scope.end && *start != binding.start
        });
        (!shadowed).then_some(binding.class_name.as_str())
    }
}

/// every write to (and escape of) `X.prototype` in a file.
#[derive(Default, Debug)]
pub struct PrototypeFacts {
    /// `X.prototype.n` → number of assignments of any value, keys of a `X.prototype = {…}` literal included.
    pub members: std::collections::HashMap<String, usize>,
    /// `X` → start bytes of the `X.prototype.n = …` assignments.
    pub member_starts: std::collections::HashMap<String, Vec<usize>>,
    /// `X` → start bytes of the whole assignments `X.prototype = …`.
    pub wholes: std::collections::HashMap<String, Vec<usize>>,
    /// `X` whose prototype is used in a way that can add or change members out of sight.
    pub open: std::collections::HashSet<String>,
    /// first byte where the file names `X.prototype` (to resolve an imported `X`).
    pub first: std::collections::HashMap<String, usize>,
    /// (child, parent, byte) of `util.inherits(C, P)`, `Object.setPrototypeOf(C.prototype,
    /// P.prototype)`, `C.prototype = Object.create(P.prototype)` and `class C extends P`.
    pub heritage: Vec<(String, String, usize)>,
    /// method names of each named class of the file.
    pub classes: std::collections::HashMap<String, Vec<String>>,
    /// `X` whose prototype chain is set by an unprovable form (whole assignment that is
    /// neither an object literal nor `Object.create(P.prototype[, d])`, `__proto__` written, `util.inherits(X, e)`
    /// with `e` not a name, `class X extends e` with `e` not a name).
    pub dynamic: std::collections::HashSet<String>,
    /// `X` with an object literal assigned to `X.prototype` (the chain ends there).
    pub literals: std::collections::HashSet<String>,
}

impl PrototypeFacts {
    /// (3): `X.prototype.n` is written exactly once and the prototype of `X` is closed.
    pub fn closed_member(&self, owner: &str, member: &str) -> bool {
        if self.open.contains(owner) || self.members.get(member) != Some(&1) {
            return false;
        }
        match self.wholes.get(owner).map(Vec::as_slice) {
            None | Some([]) => true,
            Some([whole]) => self.member_starts.get(owner).is_none_or(|starts| starts.iter().all(|s| s > whole)),
            Some(_) => false,
        }
    }

    /// the prototype of `owner` is closed in this file (no open use; one whole assignment at
    /// most, before every member write).
    pub fn closed(&self, owner: &str) -> bool {
        if self.open.contains(owner) {
            return false;
        }
        match self.wholes.get(owner).map(Vec::as_slice) {
            None | Some([]) => true,
            Some([whole]) => self.member_starts.get(owner).is_none_or(|starts| starts.iter().all(|s| s > whole)),
            Some(_) => false,
        }
    }

    pub fn has_members(&self, owner: &str) -> bool {
        let prefix = format!("{owner}.prototype.");
        self.members.keys().any(|k| k.starts_with(&prefix))
    }
}

/// `X` when `node` is `X.prototype` (a non-computed member named `prototype`).
fn prototype_owner(node: Node, source: &[u8]) -> Option<String> {
    if node.kind() != "member_expression" {
        return None;
    }
    let property = node.child_by_field_name("property")?;
    if property.kind() != "property_identifier" || property.utf8_text(source).ok()? != "prototype" {
        return None;
    }
    let object = node.child_by_field_name("object")?;
    if object.kind() == "this" {
        return None;
    }
    let owner = object.utf8_text(source).ok()?.to_owned();
    (!owner.is_empty()).then_some(owner)
}

/// `X` when `object` is the object literal of `X.prototype = {…}`.
pub fn prototype_literal_owner(object: Node, source: &[u8]) -> Option<String> {
    if object.kind() != "object" {
        return None;
    }
    let assignment = object.parent().filter(|p| p.kind() == "assignment_expression")?;
    if assignment.child_by_field_name("right") != Some(object) {
        return None;
    }
    prototype_owner(assignment.child_by_field_name("left")?, source)
}

/// the key of a pair, method or shorthand property of an object literal (`None` when computed).
fn literal_key(member: Node, source: &[u8]) -> Option<String> {
    let key = match member.kind() {
        "pair" => member.child_by_field_name("key")?,
        "method_definition" => member.child_by_field_name("name")?,
        "shorthand_property_identifier" => member,
        _ => return None,
    };
    let text = key.utf8_text(source).ok()?;
    let name = match key.kind() {
        "property_identifier" | "identifier" | "number" | "shorthand_property_identifier" => text.to_owned(),
        "string" => text.trim_matches(|c| c == '"' || c == '\'' || c == '`').to_owned(),
        _ => return None,
    };
    (!name.is_empty()).then_some(name)
}

fn accessor(method: Node) -> bool {
    let mut cursor = method.walk();
    let found = method.children(&mut cursor).any(|child| matches!(child.kind(), "get" | "set"));
    found
}

/// a method (`m() {…}`, not `get`/`set`) of the literal of `X.prototype = {…}`: name, owner and
/// the member it is (`X.prototype.m`).
fn prototype_literal_method(node: Node, source: &[u8]) -> Option<(String, Option<String>, Option<String>)> {
    if node.kind() != "method_definition" || accessor(node) {
        return None;
    }
    let owner = prototype_literal_owner(node.parent()?, source)?;
    let name = literal_key(node, source)?;
    let target = format!("{owner}.prototype.{name}");
    Some((name, Some(owner), Some(target)))
}

/// collect the writes to `X.prototype` of the tree.
pub fn prototype_facts(node: Node, source: &[u8], out: &mut PrototypeFacts) {
    if let Some(owner) = prototype_owner(node, source) {
        out.first.entry(owner.clone()).or_insert(node.start_byte());
        let parent = node.parent();
        let is_left = |n: Node| {
            n.parent().is_some_and(|a| {
                matches!(a.kind(), "assignment_expression" | "augmented_assignment_expression")
                    && a.child_by_field_name("left") == Some(n)
            })
        };
        match parent {
            // `X.prototype.k` read or assigned
            Some(member) if member.kind() == "member_expression" && member.child_by_field_name("object") == Some(node) => {
                if is_left(member) {
                    if let Some(name) = member.child_by_field_name("property").and_then(|p| p.utf8_text(source).ok()) {
                        if name == "__proto__" {
                            out.dynamic.insert(owner.clone());
                        }
                        *out.members.entry(format!("{owner}.prototype.{name}")).or_default() += 1;
                        out.member_starts.entry(owner).or_default().push(member.start_byte());
                    }
                }
            }
            // `X.prototype[k]`: written with a computed key ⇒ open
            Some(subscript) if subscript.kind() == "subscript_expression" && subscript.child_by_field_name("object") == Some(node) => {
                if is_left(subscript) {
                    out.open.insert(owner);
                }
            }
            // `X.prototype = …`
            Some(assignment) if assignment.kind() == "assignment_expression" && assignment.child_by_field_name("left") == Some(node) => {
                out.wholes.entry(owner.clone()).or_default().push(assignment.start_byte());
                // `C.prototype = Object.create(P.prototype)`
                let create = assignment
                    .child_by_field_name("right")
                    .filter(|r| r.kind() == "call_expression" && call_name(*r, source) == Some("Object.create"))
                    .and_then(|call| call.child_by_field_name("arguments"));
                let created = create
                    .and_then(|args| args.named_child(0))
                    .and_then(|first| prototype_owner(first, source))
                    .filter(|parent| identifier_like(&owner) && identifier_like(parent));
                if let Some(parent) = created {
                    out.heritage.push((owner.clone(), parent, assignment.start_byte()));
                    // property descriptors add members out of sight
                    if create.is_some_and(|args| args.named_child_count() > 1) {
                        out.open.insert(owner.clone());
                    }
                } else if assignment.child_by_field_name("right").is_some_and(|r| r.kind() == "object") {
                    out.literals.insert(owner.clone());
                } else {
                    // any other whole value sets an unknown chain
                    out.dynamic.insert(owner.clone());
                }
                if let Some(object) = assignment.child_by_field_name("right").filter(|r| r.kind() == "object") {
                    let mut cursor = object.walk();
                    for member in object.named_children(&mut cursor) {
                        match member.kind() {
                            "comment" => {}
                            "pair" | "method_definition" | "shorthand_property_identifier" => match literal_key(member, source) {
                                Some(name) => {
                                    if name == "__proto__" && member.kind() == "pair" {
                                        out.dynamic.insert(owner.clone());
                                    }
                                    *out.members.entry(format!("{owner}.prototype.{name}")).or_default() += 1
                                }
                                None => {
                                    out.open.insert(owner.clone());
                                }
                            },
                            // spread and anything else
                            _ => {
                                out.open.insert(owner.clone());
                            }
                        }
                    }
                }
            }
            // `Object.create(X.prototype)` does not change `X.prototype`
            Some(arguments)
                if arguments.kind() == "arguments"
                    && arguments
                        .parent()
                        .and_then(|call| call.child_by_field_name("function"))
                        .and_then(|f| f.utf8_text(source).ok())
                        == Some("Object.create") => {}
            // `Object.setPrototypeOf(C.prototype, P.prototype)` changes the chain of `C`, not
            // the members of `C` or `P`
            Some(arguments)
                if arguments.kind() == "arguments"
                    && arguments.parent().is_some_and(|call| call_name(call, source) == Some("Object.setPrototypeOf"))
                    && arguments.named_child_count() == 2
                    && arguments.named_child(0).and_then(|a| prototype_owner(a, source)).is_some()
                    && arguments.named_child(1).and_then(|a| prototype_owner(a, source)).is_some() =>
            {
                if arguments.named_child(0) == Some(node) {
                    let parent = arguments.named_child(1).and_then(|a| prototype_owner(a, source)).unwrap_or_default();
                    if identifier_like(&owner) && identifier_like(&parent) {
                        out.heritage.push((owner, parent, arguments.start_byte()));
                    }
                }
            }
            // `Object.defineProperty(X.prototype, "k", …)` writes the member `k`
            Some(arguments)
                if arguments.kind() == "arguments"
                    && arguments.named_child(0) == Some(node)
                    && arguments
                        .parent()
                        .and_then(|call| call.child_by_field_name("function"))
                        .and_then(|f| f.utf8_text(source).ok())
                        == Some("Object.defineProperty")
                    && arguments.named_child(1).is_some_and(|key| key.kind() == "string") =>
            {
                let key = arguments.named_child(1).and_then(|k| k.utf8_text(source).ok()).unwrap_or("");
                let name = key.trim_matches(|c| c == '"' || c == '\'');
                *out.members.entry(format!("{owner}.prototype.{name}")).or_default() += 1;
                out.member_starts.entry(owner).or_default().push(arguments.start_byte());
            }
            _ => {
                out.open.insert(owner);
            }
        }
    }
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        prototype_facts(child, source, out);
    }
}

fn call_name<'a>(call: Node, source: &'a [u8]) -> Option<&'a str> {
    call.child_by_field_name("function").and_then(|f| f.utf8_text(source).ok())
}

fn identifier_like(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '$')
}

fn string_value<'a>(node: Node, source: &'a [u8]) -> Option<&'a str> {
    if node.kind() != "string" {
        return None;
    }
    node.utf8_text(source).ok().map(|t| t.trim_matches(|c| c == '"' || c == '\'' || c == '`'))
}

/// `util.inherits(C, P)` (with `util`/`inherits` bound to `require('util'|'node:util')` or
/// imported from it), the classes of the file with their methods and `class C extends P`.
pub fn heritage_facts(root: Node, source: &[u8], out: &mut PrototypeFacts) {
    let util_module = |node: Node| string_value(node, source).is_some_and(|m| m == "util" || m == "node:util");
    // `require(name)` of one of the modules
    let requires = |node: Node, module: &dyn Fn(&str) -> bool| {
        node.kind() == "call_expression"
            && call_name(node, source) == Some("require")
            && node.child_by_field_name("arguments").and_then(|a| a.named_child(0)).and_then(|m| string_value(m, source)).is_some_and(module)
    };
    let mut util: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut inherits: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut stack = vec![root];
    let mut calls = Vec::new();
    while let Some(node) = stack.pop() {
        match node.kind() {
            "variable_declarator" => {
                // the package `inherits` is the function itself
                if let (Some(name), Some(value)) = (node.child_by_field_name("name"), node.child_by_field_name("value")) {
                    if name.kind() == "identifier" && requires(value, &|m| m == "inherits") {
                        inherits.insert(name.utf8_text(source).unwrap_or("").to_owned());
                    }
                }
                let required = node.child_by_field_name("value").filter(|v| {
                    v.kind() == "call_expression"
                        && call_name(*v, source) == Some("require")
                        && v.child_by_field_name("arguments").and_then(|a| a.named_child(0)).is_some_and(util_module)
                });
                if let (Some(_), Some(name)) = (required, node.child_by_field_name("name")) {
                    match name.kind() {
                        "identifier" => {
                            util.insert(name.utf8_text(source).unwrap_or("").to_owned());
                        }
                        "object_pattern" => {
                            let mut cursor = name.walk();
                            for property in name.named_children(&mut cursor) {
                                if property.kind() == "shorthand_property_identifier_pattern"
                                    && property.utf8_text(source).ok() == Some("inherits")
                                {
                                    inherits.insert("inherits".to_owned());
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            "import_statement" if node.child_by_field_name("source").is_some_and(util_module) => {
                let mut inner = vec![node];
                while let Some(n) = inner.pop() {
                    match n.kind() {
                        "import_clause" => {
                            let mut cursor = n.walk();
                            for c in n.named_children(&mut cursor) {
                                if c.kind() == "identifier" {
                                    util.insert(c.utf8_text(source).unwrap_or("").to_owned());
                                } else {
                                    inner.push(c);
                                }
                            }
                        }
                        "namespace_import" => {
                            let mut cursor = n.walk();
                            let id = n.named_children(&mut cursor).find(|c| c.kind() == "identifier");
                            if let Some(id) = id {
                                util.insert(id.utf8_text(source).unwrap_or("").to_owned());
                            }
                        }
                        "import_specifier" => {
                            let name = n.child_by_field_name("name").and_then(|x| x.utf8_text(source).ok());
                            let alias = n.child_by_field_name("alias").and_then(|x| x.utf8_text(source).ok());
                            if name == Some("inherits") {
                                inherits.insert(alias.unwrap_or("inherits").to_owned());
                            }
                        }
                        _ => {
                            let mut cursor = n.walk();
                            inner.extend(n.named_children(&mut cursor));
                        }
                    }
                }
            }
            "call_expression" => calls.push(node),
            "class_declaration" | "class" | "abstract_class_declaration" => {
                if let Some(name) = node.child_by_field_name("name").and_then(|n| n.utf8_text(source).ok()) {
                    let mut methods = Vec::new();
                    if let Some(body) = node.child_by_field_name("body") {
                        let mut cursor = body.walk();
                        for member in body.named_children(&mut cursor) {
                            if let Some(m) = member.child_by_field_name("name").and_then(|n| n.utf8_text(source).ok()) {
                                methods.push(m.to_owned());
                            }
                        }
                    }
                    out.classes.insert(name.to_owned(), methods);
                    let mut cursor = node.walk();
                    let heritage = node.named_children(&mut cursor).find(|c| c.kind() == "class_heritage");
                    let parent = heritage.and_then(|h| {
                        let mut cursor = h.walk();
                        let first = h.named_children(&mut cursor).next()?;
                        let value = if first.kind() == "extends_clause" { first.child_by_field_name("value")? } else { first };
                        if value.kind() == "identifier" {
                            value.utf8_text(source).ok()
                        } else {
                            None
                        }
                    });
                    if let Some(parent) = parent {
                        out.heritage.push((name.to_owned(), parent.to_owned(), node.start_byte()));
                    } else if heritage.is_some() {
                        // `class X extends e` with `e` not a name
                        out.dynamic.insert(name.to_owned());
                    }
                }
            }
            _ => {}
        }
        let mut cursor = node.walk();
        stack.extend(node.named_children(&mut cursor));
    }
    for call in calls {
        // `require('util').inherits(C, P)`
        let direct = call.child_by_field_name("function").filter(|f| f.kind() == "member_expression").is_some_and(|f| {
            f.child_by_field_name("property").and_then(|p| p.utf8_text(source).ok()) == Some("inherits")
                && f.child_by_field_name("object").is_some_and(|o| requires(o, &|m| m == "util" || m == "node:util"))
        });
        let Some(function) = call_name(call, source) else { continue };
        let bound = direct || match function.split_once('.') {
            Some((object, "inherits")) => util.contains(object),
            None => inherits.contains(function),
            _ => false,
        };
        let Some(arguments) = call.child_by_field_name("arguments").filter(|_| bound) else { continue };
        let (Some(child), Some(parent)) = (arguments.named_child(0), arguments.named_child(1)) else { continue };
        if arguments.named_child_count() == 2 && child.kind() == "identifier" && parent.kind() == "identifier" {
            out.heritage.push((
                child.utf8_text(source).unwrap_or("").to_owned(),
                parent.utf8_text(source).unwrap_or("").to_owned(),
                call.start_byte(),
            ));
        } else if child.kind() == "identifier" {
            // `util.inherits(C, e)` with `e` not a name
            out.dynamic.insert(child.utf8_text(source).unwrap_or("").to_owned());
        }
    }
}

/// the name a function declares as a possible constructor.
fn constructor_name(node: Node, source: &[u8]) -> Option<String> {
    let name = match node.kind() {
        "function_declaration" => node.child_by_field_name("name")?,
        "function_expression" => {
            let declarator = node.parent().filter(|p| p.kind() == "variable_declarator")?;
            if declarator.child_by_field_name("value") != Some(node) {
                return None;
            }
            declarator.child_by_field_name("name").filter(|n| n.kind() == "identifier")?
        }
        _ => return None,
    };
    name.utf8_text(source).ok().map(str::to_owned)
}

/// `constructor_name` of the nearest non-arrow function.
fn constructor_this(mut node: Node, source: &[u8]) -> Option<String> {
    loop {
        if node.kind() == "method_definition" {
            return None;
        }
        if function_kind(node.kind()) && node.kind() != "arrow_function" {
            return constructor_name(node, source);
        }
        node = node.parent()?;
    }
}

/// what a [`TypeDeclaration`] declares.
#[derive(Debug, Clone, PartialEq)]
pub enum DeclarationKind {
    /// `type X = ...`
    TypeAlias,
    /// `name(...): T` inside `interface Owner { ... }` (or a bodyless member of `class Owner`): the
    /// owner's name and first line
    MethodSignature { owner: String, owner_line: usize },
    /// `declare function f(): T;` or a top-level overload signature
    FunctionSignature,
}

/// a declaration with no body of its own (type alias, interface method signature).
#[derive(Debug, Clone, PartialEq)]
pub struct TypeDeclaration {
    pub kind: DeclarationKind,
    pub name: String,
    pub line_start: usize,
    pub line_end: usize,
    pub exported: bool,
}

/// a module-scope variable declaration (exported or not) with a non-function value.
#[derive(Debug, Clone, PartialEq)]
pub struct ModuleVariable {
    pub name: String,
    pub line_start: usize,
    pub line_end: usize,
    pub exported: bool,
    pub keyword: String,
    pub type_annotation: Option<String>,
}

fn function_kind(kind: &str) -> bool {
    matches!(
        kind,
        "function_declaration"
            | "function_expression"
            | "generator_function_declaration"
            | "generator_function"
            | "arrow_function"
            | "method_definition"
    )
}

fn static_method(node: Node) -> bool {
    let mut cursor = node.walk();
    let found = node
        .children(&mut cursor)
        .any(|child| child.kind() == "static");
    found
}

/// the `X` of the nearest non-arrow function when it is assigned to `X.prototype.m`.
fn prototype_this(mut node: Node, source: &[u8]) -> Option<String> {
    loop {
        if node.kind() == "method_definition" {
            // a method of `X.prototype = {…}`
            let (_, owner, _) = prototype_literal_method(node, source)?;
            return owner;
        }
        if function_kind(node.kind()) && node.kind() != "arrow_function" {
            let (_, _, target) = assigned_binding(node, source)?;
            let (owner, member) = target?.rsplit_once(".prototype.").map(|(o, m)| (o.to_owned(), m.to_owned()))?;
            return (!owner.is_empty() && !member.contains('.')).then_some(owner);
        }
        node = node.parent()?;
    }
}

/// property names assigned as `this.n = …` in the tree.
pub fn this_members(node: Node, source: &[u8], out: &mut std::collections::HashSet<String>) {
    let mut counts = std::collections::HashMap::new();
    this_member_counts(node, source, &mut counts);
    out.extend(counts.into_keys());
}

/// how many times each property name is assigned as `this.n = …` in the tree.
pub fn this_member_counts(node: Node, source: &[u8], out: &mut std::collections::HashMap<String, usize>) {
    if matches!(node.kind(), "assignment_expression" | "augmented_assignment_expression") {
        if let Some(left) = node.child_by_field_name("left").filter(|l| l.kind() == "member_expression") {
            let object = left.child_by_field_name("object");
            if object.is_some_and(|o| o.kind() == "this") {
                if let Some(name) = left.child_by_field_name("property").and_then(|p| p.utf8_text(source).ok()) {
                    *out.entry(name.to_owned()).or_default() += 1;
                }
            }
        }
    }
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        this_member_counts(child, source, out);
    }
}

/// `(X, end)` when `node` (a function or arrow function) is the value of `this.n = …` written
/// as a top-level statement of the body of a function declaring the constructor candidate `X`.
fn own_member(node: Node, source: &[u8]) -> Option<(String, usize)> {
    if !matches!(node.kind(), "function_expression" | "generator_function" | "arrow_function" | "function") {
        return None;
    }
    let assignment = node.parent().filter(|p| p.kind() == "assignment_expression")?;
    if assignment.child_by_field_name("right") != Some(node) {
        return None;
    }
    let left = assignment.child_by_field_name("left").filter(|l| l.kind() == "member_expression")?;
    if !left.child_by_field_name("object").is_some_and(|o| o.kind() == "this") {
        return None;
    }
    if left.child_by_field_name("property").is_none_or(|p| p.kind() != "property_identifier") {
        return None;
    }
    let statement = assignment.parent().filter(|p| p.kind() == "expression_statement")?;
    let body = statement.parent().filter(|p| p.kind() == "statement_block")?;
    let constructor = body.parent().filter(|f| f.child_by_field_name("body") == Some(body))?;
    if !matches!(constructor.kind(), "function_declaration" | "function_expression") {
        return None;
    }
    Some((constructor_name(constructor, source)?, statement.end_byte()))
}

fn lexical_this(mut node: Node) -> Option<(usize, bool)> {
    loop {
        if node.kind() == "method_definition" {
            return node
                .parent()
                .filter(|parent| parent.kind() == "class_body")
                .and_then(|body| body.parent())
                .map(|class| (SourceRange::declaration(class).start, static_method(node)));
        }
        if function_kind(node.kind()) && node.kind() != "arrow_function" {
            return None;
        }
        node = node.parent()?;
    }
}

pub fn binding_scope(node: Node, function_scoped: bool) -> SourceRange {
    let mut parent = node.parent();
    while let Some(scope) = parent {
        if scope.kind() == "program"
            || (function_scoped && function_kind(scope.kind()))
            || (!function_scoped
                && matches!(
                    scope.kind(),
                    "statement_block" | "for_statement" | "for_in_statement" | "switch_body"
                ))
        {
            return SourceRange::from_node(scope);
        }
        parent = scope.parent();
    }
    SourceRange::from_node(node)
}

pub fn pattern_contains(node: Node, source: &[u8], name: &str) -> bool {
    match node.kind() {
        "identifier" | "shorthand_property_identifier_pattern" => {
            node.utf8_text(source).ok() == Some(name)
        }
        "pair_pattern" => node
            .child_by_field_name("value")
            .is_some_and(|value| pattern_contains(value, source, name)),
        "assignment_pattern" | "object_assignment_pattern" => node
            .child_by_field_name("left")
            .is_some_and(|value| pattern_contains(value, source, name)),
        "object_pattern" | "array_pattern" | "rest_pattern" => {
            let mut cursor = node.walk();
            let found = node
                .named_children(&mut cursor)
                .any(|child| pattern_contains(child, source, name));
            found
        }
        _ => false,
    }
}

pub fn immutable_function_variable(node: Node) -> bool {
    node.child_by_field_name("name")
        .is_some_and(|name| name.kind() == "identifier")
        && node.child_by_field_name("value").is_some_and(|value| {
            matches!(
                value.kind(),
                "arrow_function" | "function_expression" | "generator_function"
            )
        })
        && node.parent().is_some_and(|declaration| {
            declaration
                .child(0)
                .is_some_and(|keyword| keyword.kind() == "const")
        })
}

/// the name a function/arrow expression is called by when it is the value of an assignment to a member
/// (`a.b = function…`, `A.prototype.m = …`, `this.m = …`) or of an object-literal pair (`k: function…`): the name,
/// the owner object without `.prototype` (none for `this` and pairs) and the assignment target text.
pub fn assigned_binding(node: Node, source: &[u8]) -> Option<(String, Option<String>, Option<String>)> {
    if !matches!(node.kind(), "function_expression" | "generator_function" | "arrow_function" | "function") {
        return None;
    }
    let parent = node.parent()?;
    let text = |n: Node| n.utf8_text(source).ok().map(str::to_owned);
    match parent.kind() {
        "assignment_expression" if parent.child_by_field_name("right") == Some(node) => {
            let left = parent.child_by_field_name("left").filter(|l| l.kind() == "member_expression")?;
            let name = text(left.child_by_field_name("property")?)?;
            let object = left.child_by_field_name("object")?;
            let object_text = text(object)?;
            let owner = object_text.strip_suffix(".prototype").unwrap_or(&object_text).to_owned();
            let owner = (object.kind() != "this" && !owner.is_empty()).then_some(owner);
            Some((name, owner, text(left)))
        }
        // a class field `name = (…) => …`
        "public_field_definition" if parent.child_by_field_name("value") == Some(node) => {
            let key = parent.child_by_field_name("name").filter(|k| matches!(k.kind(), "property_identifier" | "private_property_identifier"))?;
            Some((text(key)?, None, None))
        }
        "pair" if parent.child_by_field_name("value") == Some(node) => {
            let key = parent.child_by_field_name("key")?;
            let name = match key.kind() {
                "property_identifier" | "identifier" | "number" => text(key)?,
                "string" => text(key)?.trim_matches(|c| c == '"' || c == '\'' || c == '`').to_owned(),
                _ => return None,
            };
            if name.is_empty() {
                return None;
            }
            // a value of `X.prototype = {…}` is the member `X.prototype.name` of `X`
            match parent.parent().and_then(|object| prototype_literal_owner(object, source)) {
                Some(owner) => {
                    let target = format!("{owner}.prototype.{name}");
                    Some((name, Some(owner), Some(target)))
                }
                None => Some((name, None, None)),
            }
        }
        _ => None,
    }
}

impl FunctionEvidence {
    pub fn from_node(node: Node, owner: Option<usize>, source: &[u8]) -> Self {
        let mut binding_name = None;
        let mut scope = None;
        if matches!(
            node.kind(),
            "function_declaration" | "generator_function_declaration"
        ) {
            binding_name = node
                .child_by_field_name("name")
                .and_then(|name| name.utf8_text(source).ok())
                .map(str::to_owned);
            scope = Some(binding_scope(node, false));
        } else if let Some(variable) = node.parent().filter(|parent| {
            parent.kind() == "variable_declarator" && immutable_function_variable(*parent)
        }) {
            binding_name = variable
                .child_by_field_name("name")
                .and_then(|name| name.utf8_text(source).ok())
                .map(str::to_owned);
            scope = Some(binding_scope(variable, false));
        }
        let self_name = if matches!(node.kind(), "function_expression" | "generator_function") {
            node.child_by_field_name("name")
                .and_then(|name| name.utf8_text(source).ok())
                .map(str::to_owned)
        } else {
            None
        };
        let (callback_of, test_title) = callback_site(node, source);
        let assigned = assigned_binding(node, source).or_else(|| prototype_literal_method(node, source));
        Self {
            annotation_uses: Vec::new(),
            assigned_name: assigned.as_ref().map(|(name, _, _)| name.clone()),
            assigned_qualified: assigned.as_ref().and_then(|(name, owner, _)| owner.as_ref().map(|o| format!("{o}.{name}"))),
            assigned_to: assigned.and_then(|(_, _, target)| target),
            callback_of,
            test_title,
            body: node.child_by_field_name("body").map(SourceRange::from_node),
            range: SourceRange::declaration(node),
            owner,
            binding_name,
            binding_scope: scope,
            self_name,
            class_start: node
                .parent()
                .filter(|parent| parent.kind() == "class_body")
                .and_then(|body| body.parent())
                .map(|class| SourceRange::declaration(class).start),
            this_context: lexical_this(node),
            prototype_this: prototype_this(node, source),
            constructor_name: constructor_name(node, source),
            constructor_this: constructor_this(node, source),
            own_member: own_member(node, source),
            method_static: static_method(node),
            callable_method: node.kind() == "method_definition" && {
                let mut cursor = node.walk();
                let accessor = node
                    .children(&mut cursor)
                    .any(|child| matches!(child.kind(), "get" | "set"));
                !accessor
            },
        }
    }
}

impl SourceRange {
    pub fn contains(&self, byte: usize) -> bool {
        self.start <= byte && byte < self.end
    }
}
