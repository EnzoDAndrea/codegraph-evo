// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
// module, export list,
// imports, types, classes, instances, top-level, class, instance and local (`where`/`let`)
// bindings and value references of a Haskell file from the tree-sitter-haskell AST.
// Every reference to a value variable in an expression is a site (`apply`, `infix`,
// `section` or `reference`); its scope is the chain of local binders around it.
// in-file part: a local binder (a named `where`/`let` binding, or a
// variable), then the module's own top-level values, class methods and record fields;
// the rest is left to the cross-file bindings (`haskell_bindings`).

use codegraph_parser_api::{ComplexityBuilder, ComplexityMetrics};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use tree_sitter::Node;

#[derive(Debug, Clone)]
pub struct Decl {
    /// module-level: data | newtype | type | family | class | instance;
    /// bindings: value | class_method | default_method | instance_method | local.
    pub kind: &'static str,
    pub name: String,
    pub parent: Option<usize>,
    pub params: Option<usize>,
    pub line_start: usize,
    pub line_end: usize,
    /// first line of the declaration with its type signature (the
    /// `doc` comment is above it); `line_start` otherwise.
    pub doc_line: usize,
    /// Byte offset of the binder (name) of the first equation or signature.
    pub name_byte: usize,
    pub signature: Option<String>,
    /// Types: record fields and constructors; classes: methods.
    pub fields: Vec<String>,
    pub constructors: Vec<String>,
    /// Fields of each record constructor.
    pub constructor_fields: Vec<(String, Vec<String>)>,
    pub methods: Vec<String>,
    pub complexity: Option<ComplexityMetrics>,
    /// (written name, `deriving` | `pragma`): derived classes of a type (with standalone `deriving instance`),
    /// pragmas naming a top-level value (`INLINE`, `DEPRECATED`, …).
    pub annotations: Vec<(String, &'static str)>,
    /// another branch of the preprocessor (`#else`) defines the name too: never a proven target.
    pub alternative: bool,
}

impl Decl {
    pub fn is_type(&self) -> bool {
        matches!(self.kind, "data" | "newtype" | "type" | "family" | "class" | "instance")
    }
}

/// An item of an export or import list.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Item {
    /// `var` (value or operator), `type` (type, class), `module` (`module M` export).
    pub kind: &'static str,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub qualifier: Option<String>,
    /// `T(..)`.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub all: bool,
    /// `T(a, b)`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub subs: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Import {
    pub module: String,
    pub qualified: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    /// Import list (`None`: everything); with `hiding` the names excluded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub items: Option<Vec<Item>>,
    pub hiding: bool,
    pub line: usize,
}

#[derive(Debug, Clone)]
pub struct Site {
    pub caller: Option<usize>,
    pub name: String,
    /// Qualifier as written (`M` in `M.size`).
    pub qualifier: Option<String>,
    pub kind: &'static str,
    pub args: usize,
    pub line: usize,
    pub start_byte: usize,
    pub end_byte: usize,
    /// Ok(decl) or the reason; `imported` is left to the cross-file bindings.
    pub resolution: Result<usize, &'static str>,
    /// Constructors of enclosing `C{..}` patterns not declared in the file (innermost
    /// first): their fields may bind the name; `resolution` is the binding past them.
    pub wildcards: Vec<String>,
}

#[derive(Debug, Default)]
pub struct Model {
    pub module: Option<String>,
    /// Export list; `None` exports every top-level entity.
    pub exports: Option<Vec<Item>>,
    pub imports: Vec<Import>,
    pub decls: Vec<Decl>,
    pub sites: Vec<Site>,
    /// Variables bound by top-level pattern bindings (`(a, b) = …`).
    pub pattern_vars: Vec<String>,
}

fn named<'n>(node: Node<'n>) -> Vec<Node<'n>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor).filter(|c| !matches!(c.kind(), "comment" | "haddock" | "pragma" | "cpp")).collect()
}

fn fields<'n>(node: Node<'n>, name: &str) -> Vec<Node<'n>> {
    let mut cursor = node.walk();
    let found: Vec<Node<'n>> = node.children_by_field_name(name, &mut cursor).filter(|c| c.is_named()).collect();
    found
}

fn field<'n>(node: Node<'n>, name: &str) -> Option<Node<'n>> {
    fields(node, name).into_iter().next()
}

/// Last line of a node without trailing comments.
fn content_end(node: Node) -> usize {
    let mut cursor = node.walk();
    let children: Vec<Node> = node.children(&mut cursor).collect();
    match children.iter().rev().find(|c| !matches!(c.kind(), "comment" | "haddock" | "cpp" | "pragma")) {
        Some(last) if last.child_count() > 0 => content_end(*last),
        Some(last) => {
            let end = last.end_position();
            if end.column == 0 && end.row > 0 {
                end.row
            } else {
                end.row + 1
            }
        }
        None => node.end_position().row + 1,
    }
}

/// A local scope: names bound by patterns (`None`) or named bindings (`Some(decl)`).
type Scope = HashMap<String, Option<usize>>;

struct Walker<'a> {
    source: &'a [u8],
    model: Model,
    scopes: Vec<Scope>,
    /// Record fields and constructors of the file's types (for `T{..}` and puns).
    constructor_fields: HashMap<String, Vec<String>>,
    /// OverloadedRecordDot: `e.f` is a field selection, otherwise a composition.
    record_dot: bool,
}

pub fn analyze(root: Node, source: &[u8]) -> Model {
    let record_dot = String::from_utf8_lossy(source).contains("OverloadedRecordDot");
    let mut walker = Walker { source, model: Model::default(), scopes: Vec::new(), constructor_fields: HashMap::new(), record_dot };
    walker.file(root);
    let mut model = walker.model;
    let (top, local) = alternatives(source);
    for decl in &mut model.decls {
        decl.alternative |= if decl.kind == "local" { &local } else { &top }.contains(&decl.name);
    }
    resolve(&mut model);
    model
}

/// The names more than one branch of a preprocessor conditional defines, at the top level and in an indented block. The
/// grammar skips the text of `#else`, so its definitions have no node: they are read from the lines.
fn alternatives(source: &[u8]) -> (HashSet<String>, HashSet<String>) {
    const WORDS: &[&str] = &["module", "import", "infix", "infixl", "infixr", "type", "data", "newtype", "class", "instance", "deriving", "default",
        "foreign", "where", "if", "then", "else", "case", "of", "let", "in", "do", "mdo", "rec", "forall"];
    let text = String::from_utf8_lossy(source);
    let mut found = (HashSet::new(), HashSet::new());
    // per open conditional: the names of its earlier branches and those of the current one, with whether they are indented
    let mut open: Vec<(HashSet<(String, bool)>, HashSet<(String, bool)>)> = Vec::new();
    for line in text.lines() {
        if let Some(directive) = line.strip_prefix('#').map(str::trim_start) {
            if directive.starts_with("if") {
                open.push(Default::default());
            } else if directive.starts_with("el") {
                if let Some((earlier, current)) = open.last_mut() {
                    earlier.extend(current.drain());
                }
            } else if directive.starts_with("endif") {
                // what an inner conditional defines, a branch of the outer one defines
                if let Some((mut earlier, current)) = open.pop() {
                    earlier.extend(current);
                    if let Some((_, outer)) = open.last_mut() {
                        outer.extend(earlier);
                    }
                }
            }
            continue;
        }
        let Some((earlier, current)) = open.last_mut() else { continue };
        let indented = line.starts_with([' ', '\t']);
        let code = line.trim_start().strip_prefix("let ").unwrap_or(line.trim_start());
        let name: String = match code.strip_prefix('(') {
            Some(operator) => operator.chars().take_while(|c| *c != ')' && !c.is_whitespace()).collect(),
            None => code.chars().take_while(|c| c.is_alphanumeric() || matches!(c, '_' | '\'')).collect(),
        };
        let defines = !name.is_empty() && !name.starts_with(|c: char| c.is_uppercase() || c.is_numeric()) && !WORDS.contains(&name.as_str())
            && (!indented || code.contains(" =") || code.contains("::"));
        if defines {
            if earlier.contains(&(name.clone(), indented)) {
                if indented { found.1.insert(name.clone()) } else { found.0.insert(name.clone()) };
            }
            current.insert((name, indented));
        }
    }
    found
}

impl<'a> Walker<'a> {
    fn text(&self, node: Node) -> String {
        node.utf8_text(self.source).unwrap_or("").to_string()
    }

    fn line(node: Node) -> usize {
        node.start_position().row + 1
    }

    fn file(&mut self, root: Node) {
        let mut declarations = None;
        for child in named(root) {
            match child.kind() {
                "header" => {
                    self.model.module = field(child, "module").map(|m| self.text(m));
                    if let Some(exports) = field(child, "exports") {
                        let items = named(exports).into_iter().filter_map(|e| self.item(e)).collect();
                        self.model.exports = Some(items);
                    }
                }
                "imports" => {
                    for import in named(child).into_iter().filter(|i| i.kind() == "import") {
                        self.import(import);
                    }
                }
                "declarations" => declarations = Some(child),
                _ => {}
            }
        }
        if let Some(declarations) = declarations {
            let items = named(declarations);
            // Types first: constructor fields are needed by `T{..}` patterns anywhere.
            for item in &items {
                self.type_decl(*item, None);
            }
            self.bindings(&items, None, "value");
            self.top_annotations(declarations);
        }
    }

    /// Export or import list item.
    fn item(&self, node: Node) -> Option<Item> {
        match node.kind() {
            "module_export" => Some(Item { kind: "module", name: field(node, "module").map(|m| self.text(m))?, qualifier: None, all: false, subs: Vec::new() }),
            "export" | "import_name" => {
                if field(node, "namespace").is_some() {
                    // `pattern P` / `type (+)`: not values of the model.
                    return None;
                }
                let (kind, target) = if let Some(v) = field(node, "variable") {
                    ("var", v)
                } else if let Some(o) = field(node, "operator") {
                    ("var", o)
                } else {
                    ("type", field(node, "type")?)
                };
                let (qualifier, name) = self.split_name(target);
                let mut item = Item { kind, name, qualifier, all: false, subs: Vec::new() };
                if let Some(children) = field(node, "children") {
                    for sub in named(children) {
                        match sub.kind() {
                            "all_names" => item.all = true,
                            _ => {
                                let (_, n) = self.split_name(sub);
                                item.subs.push(n);
                            }
                        }
                    }
                }
                Some(item)
            }
            _ => None,
        }
    }

    /// (qualifier, bare name) of a name node; operators lose their parentheses.
    fn split_name(&self, node: Node) -> (Option<String>, String) {
        match node.kind() {
            "qualified" => {
                // The module node of a qualified name includes the final dot.
                let module = field(node, "module").map(|m| self.text(m).trim_end_matches('.').to_string());
                let id = field(node, "id").map(|i| self.split_name(i).1).unwrap_or_default();
                (module, id)
            }
            "prefix_id" | "infix_id" | "parens" | "associated_type" | "field_name" | "namespace" => match named(node).first() {
                Some(inner) => self.split_name(*inner),
                None => (None, self.text(node)),
            },
            // An operator token may include the space before it (`f .g`).
            _ => (None, self.text(node).trim().to_string()),
        }
    }

    fn import(&mut self, node: Node) {
        let module = field(node, "module").map(|m| self.text(m)).unwrap_or_default();
        // `qualified` (also postpositive) and `hiding` are keywords of the import itself.
        let mut cursor = node.walk();
        let keywords: Vec<&str> = node.children(&mut cursor).filter(|c| !c.is_named()).map(|c| c.kind()).collect();
        let qualified = keywords.contains(&"qualified");
        let hiding = keywords.contains(&"hiding");
        let alias = field(node, "alias").map(|a| self.text(a));
        let items = field(node, "names").map(|list| named(list).into_iter().filter_map(|i| self.item(i)).collect());
        self.model.imports.push(Import { module, qualified, alias, items, hiding, line: Self::line(node) });
    }

    fn declare(&mut self, decl: Decl) -> usize {
        self.model.decls.push(decl);
        self.model.decls.len() - 1
    }

    fn new_decl(kind: &'static str, name: String, parent: Option<usize>, node: Node, name_byte: usize) -> Decl {
        Decl {
            kind,
            name,
            parent,
            params: None,
            line_start: Self::line(node),
            line_end: content_end(node),
            doc_line: Self::line(node),
            name_byte,
            signature: None,
            fields: Vec::new(),
            constructors: Vec::new(),
            constructor_fields: Vec::new(),
            methods: Vec::new(),
            complexity: None,
            annotations: Vec::new(),
            alternative: false,
        }
    }

    /// data/newtype/type/family/class/instance declarations (bodies come later).
    fn type_decl(&mut self, node: Node, parent: Option<usize>) {
        let kind = match node.kind() {
            "data_type" => "data",
            "newtype" => "newtype",
            "type_synomym" => "type",
            "type_family" | "data_family" => "family",
            _ => return,
        };
        let Some(name_node) = field(node, "name") else { return };
        let name = self.split_name(name_node).1;
        let mut decl = Self::new_decl(kind, name, parent, node, name_node.start_byte());
        let mut constructors = Vec::new();
        self.constructors(node, &mut constructors);
        for (constructor, cfields) in &constructors {
            decl.constructors.push(constructor.clone());
            for f in cfields {
                if !decl.fields.contains(f) {
                    decl.fields.push(f.clone());
                }
            }
            self.constructor_fields.insert(constructor.clone(), cfields.clone());
        }
        decl.constructor_fields = constructors;
        for clause in fields(node, "deriving") {
            if let Some(classes) = field(clause, "classes") {
                self.derived(classes, &mut decl.annotations);
            }
        }
        self.declare(decl);
    }

    /// the class names of a `deriving` clause (`C`, `M.C`, `(C, D)`).
    fn derived(&self, node: Node, out: &mut Vec<(String, &'static str)>) {
        match node.kind() {
            "name" | "qualified" | "constructor" => out.push((self.text(node).split_whitespace().collect(), "deriving")),
            "tuple" | "parens" => {
                for c in named(node) {
                    self.derived(c, out);
                }
            }
            _ => {}
        }
    }

    /// standalone `deriving instance C T` and top-level pragmas naming values, attached to the declarations of
    /// the file (types and top-level values of that name).
    fn top_annotations(&mut self, declarations: Node) {
        let mut cursor = declarations.walk();
        let all: Vec<Node> = declarations.named_children(&mut cursor).collect();
        for item in all {
            match item.kind() {
                "deriving_instance" => {
                    let class = field(item, "name").map(|n| self.text(n).split_whitespace().collect::<String>());
                    let ty = field(item, "patterns").and_then(|p| named(p).into_iter().next()).map(|n| self.text(n));
                    if let (Some(class), Some(ty)) = (class, ty) {
                        let ty = ty.rsplit('.').next().unwrap_or(&ty).to_owned();
                        if let Some(d) = self.model.decls.iter_mut().find(|d| d.parent.is_none() && matches!(d.kind, "data" | "newtype") && d.name == ty) {
                            d.annotations.push((class, "deriving"));
                        }
                    }
                }
                "pragma" => {
                    let text = self.text(item);
                    let inner = text.trim().trim_start_matches("{-#").trim_end_matches("#-}").trim();
                    let mut words = inner.splitn(2, char::is_whitespace);
                    let word = words.next().unwrap_or("").to_uppercase();
                    if !matches!(
                        word.as_str(),
                        "INLINE" | "NOINLINE" | "INLINABLE" | "INLINEABLE" | "OPAQUE" | "DEPRECATED" | "WARNING" | "SPECIALIZE" | "SPECIALISE"
                    ) {
                        continue;
                    }
                    let rest = words.next().unwrap_or("");
                    let rest = rest[..rest.find(['"', ':']).unwrap_or(rest.len())].trim_start_matches(|c: char| c == '[' || c.is_ascii_digit() || c == ']' || c == '~' || c.is_whitespace());
                    for name in rest.split([',', ' ', '\n', '\t']).map(|n| n.trim_matches(|c| c == '(' || c == ')')).filter(|n| !n.is_empty()) {
                        for d in self.model.decls.iter_mut().filter(|d| d.parent.is_none() && (d.kind == "value" || d.is_type()) && d.name == name) {
                            if !d.annotations.iter().any(|a| a.0 == word) {
                                d.annotations.push((word.clone(), "pragma"));
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// Constructors and their record fields under a data/newtype declaration.
    fn constructors(&self, node: Node, out: &mut Vec<(String, Vec<String>)>) {
        for child in named(node) {
            match child.kind() {
                "data_constructor" | "newtype_constructor" | "gadt_constructor" => {
                    let mut names = Vec::new();
                    let mut cfields = Vec::new();
                    self.constructor_parts(child, &mut names, &mut cfields);
                    for n in names {
                        out.push((n, cfields.clone()));
                    }
                }
                "data_constructors" | "gadt_constructors" => self.constructors(child, out),
                _ => {}
            }
        }
    }

    fn constructor_parts(&self, node: Node, names: &mut Vec<String>, cfields: &mut Vec<String>) {
        for child in named(node) {
            match child.kind() {
                "constructor" => names.push(self.text(child)),
                "prefix_id" if names.is_empty() => names.push(self.split_name(child).1),
                "binding_list" => {
                    for c in named(child) {
                        names.push(self.split_name(c).1);
                    }
                }
                "field" => {
                    for n in fields(child, "name") {
                        cfields.push(self.split_name(n).1);
                    }
                }
                "fields" | "record" | "prefix" | "infix" | "special" => self.constructor_parts(child, names, cfields),
                "constructor_operator" if node.kind() == "infix" => names.push(self.text(child)),
                _ => {}
            }
        }
    }

    /// The binder of a `function`/`bind`: (name, name node, number of patterns).
    fn binder<'n>(&self, node: Node<'n>) -> Option<(String, Node<'n>, usize)> {
        let patterns = field(node, "patterns").map(|p| named(p).len()).unwrap_or(0);
        if let Some(name) = field(node, "name") {
            return Some((self.split_name(name).1, name, patterns));
        }
        // `!x = e` is a (strict) variable binding, not a pattern binding, as in GHC.
        if let Some(var) = field(node, "pattern").filter(|p| p.kind() == "strict").and_then(|p| field(p, "pattern")).filter(|v| v.kind() == "variable") {
            return Some((self.text(var), var, 0));
        }
        // Infix definition `x <+> y = …` / `(x <+> y) z = …`.
        let head = named(node).into_iter().find(|c| matches!(c.kind(), "infix" | "function_head_parens"))?;
        let infix = if head.kind() == "infix" { head } else { named(head).into_iter().find(|c| c.kind() == "infix")? };
        let op = field(infix, "operator").filter(|op| self.is_var(*op))?; // `x :| xs = …` binds a pattern
        Some((self.split_name(op).1, op, patterns + 2))
    }

    /// Bindings of a declaration group (top level, class/instance body, `where`/`let`).
    /// Consecutive equations of one name are one binding. Returns the names bound.
    fn bindings(&mut self, items: &[Node], parent: Option<usize>, kind: &'static str) -> Vec<(String, Option<usize>)> {
        // Pass 1: declare.
        let mut groups: Vec<(usize, Vec<Node>)> = Vec::new();
        let mut bound: Vec<(String, Option<usize>)> = Vec::new();
        let mut last: Option<String> = None;
        let mut signatures: HashMap<String, String> = HashMap::new();
        let mut signature_lines: HashMap<String, usize> = HashMap::new();
        let mut pattern_binds: Vec<Node> = Vec::new();
        let mut splices: Vec<Node> = Vec::new();
        for item in items {
            match item.kind() {
                // a top-level Template Haskell splice (`$(…)` or bare) runs at compile
                // time; the names it uses are sites of the file.
                "top_splice" if kind == "value" => {
                    splices.push(*item);
                    last = None;
                }
                "signature" => {
                    let text = self.text(*item).split_whitespace().collect::<Vec<_>>().join(" ");
                    for name in self.signature_names(*item) {
                        signature_lines.insert(name.clone(), Self::line(*item));
                        signatures.insert(name, text.clone());
                    }
                    last = None;
                }
                "function" | "bind" => {
                    let Some((name, name_node, params)) = self.binder(*item) else {
                        // Pattern binding `(a, b) = …`: variables, no Function.
                        let mut vars = Vec::new();
                        if let Some(p) = field(*item, "pattern") {
                            self.pattern_vars(p, &mut vars);
                        }
                        if kind == "value" {
                            self.model.pattern_vars.extend(vars.iter().cloned());
                        }
                        for v in vars {
                            bound.push((v, None));
                        }
                        pattern_binds.push(*item);
                        last = None;
                        continue;
                    };
                    let same = last.as_deref() == Some(name.as_str())
                        && groups.last().is_none_or(|(_, equations)| !self.other_branch(equations[0].start_byte(), item.start_byte()));
                    if same {
                        let group = groups.last_mut().unwrap();
                        group.1.push(*item);
                        let end = content_end(*item);
                        self.model.decls[group.0].line_end = end;
                        continue;
                    }
                    let mut decl = Self::new_decl(kind, name.clone(), parent, *item, name_node.start_byte());
                    decl.params = Some(params);
                    let index = self.declare(decl);
                    groups.push((index, vec![*item]));
                    bound.push((name.clone(), Some(index)));
                    last = Some(name);
                }
                "comment" | "haddock" | "cpp" | "pragma" => {}
                _ => last = None,
            }
        }
        for (index, _) in &groups {
            let name = self.model.decls[*index].name.clone();
            self.model.decls[*index].signature = signatures.get(&name).cloned();
            if let Some(&line) = signature_lines.get(&name) {
                let decl = &mut self.model.decls[*index];
                decl.doc_line = decl.doc_line.min(line);
            }
        }
        if kind == "value" {
            // Top level: class and instance declarations, then the values' bodies.
            for item in items {
                match item.kind() {
                    "class" => self.class(*item),
                    "instance" => self.instance(*item),
                    _ => {}
                }
            }
        }
        // Pass 2: bodies (the scope of the group is set by the caller).
        let local = kind == "local";
        if local {
            let scope: Scope = bound.iter().cloned().collect();
            self.scopes.push(scope);
        }
        for (index, equations) in groups {
            let mut builder = ComplexityBuilder::new();
            for equation in &equations {
                complexity(*equation, &mut builder, self.source);
                self.equation(*equation, Some(index));
            }
            self.model.decls[index].complexity = Some(builder.build());
        }
        for item in pattern_binds {
            self.equation(item, parent.filter(|_| local || kind != "value"));
        }
        for splice in splices {
            self.expr(splice, None);
        }
        if local {
            self.scopes.pop();
        }
        bound
    }

    /// of two equations, the second stands in another branch of the preprocessor (`#else`) or in another
    /// conditional: two definitions, of which the compiler sees one.
    fn other_branch(&self, first: usize, second: usize) -> bool {
        let mut depth = 0i32;
        let mut left = false;
        for line in String::from_utf8_lossy(&self.source[first.min(second)..second]).lines().skip(1) {
            let Some(directive) = line.strip_prefix('#').map(str::trim_start) else { continue };
            if directive.starts_with("if") {
                depth += 1;
            } else if directive.starts_with("endif") {
                depth -= 1;
                if depth < 0 {
                    (depth, left) = (0, true);
                }
            } else if depth == 0 && directive.starts_with("el") {
                return true;
            }
        }
        left && depth > 0
    }

    fn signature_names(&self, node: Node) -> Vec<String> {
        if let Some(name) = field(node, "name") {
            return vec![self.split_name(name).1];
        }
        match field(node, "names") {
            Some(list) => named(list).into_iter().map(|n| self.split_name(n).1).collect(),
            None => Vec::new(),
        }
    }

    fn class(&mut self, node: Node) {
        let Some(name_node) = field(node, "name") else { return };
        let name = self.split_name(name_node).1;
        let index = self.declare(Self::new_decl("class", name, None, node, name_node.start_byte()));
        let Some(body) = field(node, "declarations") else { return };
        let items = named(body);
        for item in &items {
            if item.kind() == "signature" {
                let text = self.text(*item).split_whitespace().collect::<Vec<_>>().join(" ");
                let names: Vec<(String, usize)> = match field(*item, "name") {
                    Some(n) => vec![(self.split_name(n).1, n.start_byte())],
                    None => field(*item, "names").map(|l| named(l).into_iter().map(|n| (self.split_name(n).1, n.start_byte())).collect()).unwrap_or_default(),
                };
                for (method, byte) in names {
                    let mut decl = Self::new_decl("class_method", method.clone(), Some(index), *item, byte);
                    decl.signature = Some(text.clone());
                    self.declare(decl);
                    self.model.decls[index].methods.push(method);
                }
            }
        }
        for item in &items {
            self.type_decl(*item, Some(index)); // associated type and data families
        }
        let defaults: Vec<Node> = items.into_iter().filter(|i| matches!(i.kind(), "function" | "bind")).collect();
        self.bindings(&defaults, Some(index), "default_method");
    }

    fn instance(&mut self, node: Node) {
        let head: Vec<String> = [field(node, "name"), field(node, "patterns")].into_iter().flatten().map(|n| self.text(n)).collect();
        let name = format!("instance {}", head.join(" ").split_whitespace().collect::<Vec<_>>().join(" "));
        let byte = field(node, "name").map_or(node.start_byte(), |n| n.start_byte());
        let index = self.declare(Self::new_decl("instance", name, None, node, byte));
        let Some(body) = field(node, "declarations") else { return };
        let items: Vec<Node> = named(body).into_iter().filter(|i| matches!(i.kind(), "function" | "bind")).collect();
        self.bindings(&items, Some(index), "instance_method");
    }

    /// One equation: patterns bind for guards, body and `where`.
    fn equation(&mut self, node: Node, caller: Option<usize>) {
        // Arguments bind left to right: a view pattern sees the arguments before it.
        self.scopes.push(Scope::new());
        let mut heads: Vec<Node> = named(node).into_iter().filter(|c| matches!(c.kind(), "infix" | "function_head_parens")).collect();
        heads.extend(field(node, "patterns").map(named).unwrap_or_default());
        for p in heads {
            let mut vars = Vec::new();
            if matches!(p.kind(), "infix" | "function_head_parens") {
                self.head_patterns(p, caller, &mut vars);
            } else {
                self.pattern(p, caller, &mut vars);
            }
            let scope = self.scopes.last_mut().unwrap();
            for v in vars {
                scope.insert(v, None);
            }
        }
        if field(node, "name").is_none() && field(node, "pattern").is_some() {
            // Pattern binding: its variables are bound by the enclosing group.
            let mut ignored = Vec::new();
            self.pattern(field(node, "pattern").unwrap(), caller, &mut ignored);
        }
        self.rhs(node, caller);
        self.scopes.pop();
    }

    fn head_patterns(&mut self, head: Node, caller: Option<usize>, vars: &mut Vec<String>) {
        match head.kind() {
            "infix" => {
                for side in ["left_operand", "right_operand"] {
                    if let Some(p) = field(head, side) {
                        self.pattern(p, caller, vars);
                    }
                }
            }
            "function_head_parens" => {
                for c in named(head) {
                    self.head_patterns(c, caller, vars);
                }
            }
            _ => {}
        }
    }

    /// `where` bindings, then guards and bodies of the `match` children.
    fn rhs(&mut self, node: Node, caller: Option<usize>) {
        let binds = field(node, "binds");
        let pushed = match binds {
            Some(b) => {
                self.local_binds(b, caller);
                true
            }
            None => false,
        };
        for m in fields(node, "match") {
            self.matched(m, caller);
        }
        if let Some(e) = field(node, "expression") {
            self.expr(e, caller);
        }
        if pushed {
            self.scopes.pop();
        }
    }

    /// Declares a `where`/`let` group and leaves its scope pushed.
    fn local_binds(&mut self, node: Node, caller: Option<usize>) {
        let items = named(node);
        let names = self.bindings(&items, caller, "local");
        self.scopes.push(names.into_iter().collect());
    }

    /// `| guards = expression` or `= expression`.
    fn matched(&mut self, node: Node, caller: Option<usize>) {
        let mut pushed = 0;
        if let Some(guards) = field(node, "guards") {
            for guard in named(guards) {
                pushed += self.guard(guard, caller);
            }
        }
        if let Some(e) = field(node, "expression") {
            self.expr(e, caller);
        }
        for _ in 0..pushed {
            self.scopes.pop();
        }
    }

    /// A guard or comprehension qualifier; returns the scopes it pushed.
    fn guard(&mut self, node: Node, caller: Option<usize>) -> usize {
        match node.kind() {
            "pattern_guard" | "generator" => {
                if let Some(e) = field(node, "expression") {
                    self.expr(e, caller);
                }
                let mut vars = Vec::new();
                if let Some(p) = field(node, "pattern") {
                    self.pattern(p, caller, &mut vars);
                }
                self.scopes.push(vars.into_iter().map(|v| (v, None)).collect());
                1
            }
            "let" => match field(node, "binds") {
                Some(b) => {
                    self.local_binds(b, caller);
                    1
                }
                None => 0,
            },
            _ => {
                self.expr(node, caller);
                0
            }
        }
    }

    /// Variables bound by a pattern; expressions inside it (view patterns) are visited.
    fn pattern(&mut self, node: Node, caller: Option<usize>, vars: &mut Vec<String>) {
        match node.kind() {
            "variable" => vars.push(self.text(node)),
            "prefix_id" if self.is_var(node) => vars.push(self.split_name(node).1), // `(><)` argument
            "as" => {
                if let Some(b) = field(node, "bind") {
                    vars.push(self.text(b));
                }
                if let Some(p) = field(node, "pattern") {
                    self.pattern(p, caller, vars);
                }
            }
            "view_pattern" => {
                if let Some(e) = field(node, "expression") {
                    self.expr(e, caller);
                }
                if let Some(p) = field(node, "pattern") {
                    self.pattern(p, caller, vars);
                }
            }
            "record" => {
                let constructor = field(node, "constructor").map(|c| self.split_name(c).1);
                let mut explicit = Vec::new();
                let mut wildcard = false;
                for f in fields(node, "field") {
                    if f.kind() != "field_pattern" {
                        continue;
                    }
                    let fname = field(f, "field").map(|n| self.split_name(n).1);
                    match field(f, "pattern") {
                        Some(p) => self.pattern(p, caller, vars),
                        None => {
                            if let Some(n) = &fname {
                                vars.push(n.clone()); // NamedFieldPuns
                            } else {
                                wildcard = true;
                            }
                        }
                    }
                    if let Some(n) = fname {
                        explicit.push(n);
                    }
                    let mut cursor = f.walk();
                    if f.children(&mut cursor).any(|c| c.kind() == "wildcard") {
                        wildcard = true;
                    }
                }
                if wildcard {
                    // RecordWildCards: the constructor's remaining fields.
                    match constructor.as_ref().and_then(|c| self.constructor_fields.get(c)) {
                        Some(cf) => vars.extend(cf.iter().filter(|f| !explicit.contains(f)).cloned()),
                        None => {
                            // Resolved by the cross-file bindings (constructor as written).
                            let written = field(node, "constructor").map(|c| self.text(c)).unwrap_or_default();
                            vars.push(format!("{WILDCARD}{written}"));
                        }
                    }
                }
            }
            "signature" => {
                if let Some(p) = field(node, "pattern") {
                    self.pattern(p, caller, vars);
                }
            }
            "splice" | "quasiquote" => {}
            _ => {
                for child in named(node) {
                    self.pattern(child, caller, vars);
                }
            }
        }
    }

    fn site(&mut self, node: Node, kind: &'static str, args: usize, caller: Option<usize>) {
        let (qualifier, name) = self.split_name(node);
        let text = self.text(node);
        let start_byte = node.start_byte() + (text.len() - text.trim_start().len());
        let line = Self::line(node) + self.source[node.start_byte()..start_byte].iter().filter(|b| **b == b'\n').count();
        let mut site = Site {
            caller,
            name,
            qualifier,
            kind,
            args,
            line,
            start_byte,
            end_byte: node.end_byte(),
            resolution: Err("unresolved"),
            wildcards: Vec::new(),
        };
        // Local scope is resolved now, while the scope chain is known.
        if site.qualifier.is_none() {
            for scope in self.scopes.iter().rev() {
                if let Some(binding) = scope.get(&site.name) {
                    site.resolution = binding.ok_or("local_variable");
                    break;
                }
                let mut wild: Vec<String> = scope.keys().filter_map(|k| k.strip_prefix(WILDCARD)).map(str::to_string).collect();
                wild.sort();
                site.wildcards.extend(wild);
            }
        }
        self.model.sites.push(site);
    }

    /// Is the node a value-variable reference (not a constructor)?
    fn is_var(&self, node: Node) -> bool {
        match node.kind() {
            "variable" | "operator" => true,
            "qualified" => field(node, "id").is_some_and(|i| matches!(i.kind(), "variable" | "operator")),
            "prefix_id" | "infix_id" => named(node).first().is_some_and(|i| self.is_var(*i)),
            _ => false,
        }
    }

    fn expr(&mut self, node: Node, caller: Option<usize>) {
        match node.kind() {
            "variable" | "qualified" | "prefix_id" => {
                if self.is_var(node) {
                    self.site(node, "reference", 0, caller);
                }
            }
            "apply" => {
                let mut head = node;
                let mut args = Vec::new();
                while head.kind() == "apply" {
                    if let Some(a) = field(head, "argument") {
                        args.push(a);
                    }
                    match field(head, "function") {
                        Some(f) => head = f,
                        None => break,
                    }
                }
                let count = args.iter().filter(|a| !matches!(a.kind(), "type_application" | "explicit_type" | "kind_application")).count();
                if self.is_var(head) {
                    // Only type arguments (`f @T`): not an application of values.
                    self.site(head, if count == 0 { "reference" } else { "apply" }, count, caller);
                } else if head.kind() != "apply" {
                    self.expr(head, caller);
                }
                for a in args.into_iter().rev() {
                    self.expr(a, caller);
                }
            }
            "infix" => {
                // `f $ x` and `x & f` apply f
                let operator = field(node, "operator").map(|o| self.text(o)).unwrap_or_default();
                let applies = |n: Node, operators: &[&str]| operators.contains(&operator.trim()) && matches!(n.kind(), "variable" | "qualified" | "prefix_id") && self.is_var(n);
                let (left, right) = (field(node, "left_operand").filter(|l| applies(*l, &["$", "$!"])), field(node, "right_operand").filter(|r| applies(*r, &["&"])));
                if let Some(f) = left {
                    self.site(f, "apply", 1, caller);
                } else if let Some(l) = field(node, "left_operand") {
                    self.expr(l, caller);
                }
                if let Some(op) = field(node, "operator") {
                    if self.is_var(op) {
                        self.site(op, "infix", 2, caller);
                    }
                }
                if let Some(f) = right {
                    self.site(f, "apply", 1, caller);
                } else if let Some(r) = field(node, "right_operand") {
                    self.expr(r, caller);
                }
            }
            "left_section" | "right_section" => {
                for child in named(node) {
                    if matches!(child.kind(), "operator" | "infix_id" | "qualified") && node.child_by_field_name("left_operand") != Some(child) && node.child_by_field_name("right_operand") != Some(child) {
                        if self.is_var(child) {
                            self.site(child, "section", 1, caller);
                        }
                    } else {
                        self.expr(child, caller);
                    }
                }
            }
            "lambda" => {
                let mut vars = Vec::new();
                if let Some(p) = field(node, "patterns") {
                    for c in named(p) {
                        self.pattern(c, caller, &mut vars);
                    }
                }
                self.scopes.push(vars.into_iter().map(|v| (v, None)).collect());
                if let Some(e) = field(node, "expression") {
                    self.expr(e, caller);
                }
                self.scopes.pop();
            }
            "let_in" => {
                let pushed = match field(node, "binds") {
                    Some(b) => {
                        self.local_binds(b, caller);
                        true
                    }
                    None => false,
                };
                if let Some(e) = field(node, "expression") {
                    self.expr(e, caller);
                }
                if pushed {
                    self.scopes.pop();
                }
            }
            "case" | "lambda_case" | "lambda_cases" => {
                for child in named(node) {
                    if child.kind() == "alternatives" {
                        for alt in named(child) {
                            self.alternative(alt, caller);
                        }
                    } else {
                        self.expr(child, caller);
                    }
                }
            }
            "multi_way_if" => {
                for m in fields(node, "match") {
                    self.matched(m, caller);
                }
            }
            "do" | "rec" => self.statements(node, caller),
            "list_comprehension" => {
                let mut pushed = 0;
                // Parallel comprehensions: each branch binds for the expression.
                for qualifiers in fields(node, "qualifiers") {
                    for q in named(qualifiers) {
                        pushed += self.guard(q, caller);
                    }
                }
                if let Some(e) = field(node, "expression") {
                    self.expr(e, caller);
                }
                for _ in 0..pushed {
                    self.scopes.pop();
                }
            }
            "record" => {
                // Construction `C { f = e }` / update `r { f = e }`: labels are not sites.
                if let Some(e) = field(node, "expression") {
                    self.expr(e, caller);
                }
                for f in fields(node, "field") {
                    if let Some(e) = field(f, "expression") {
                        self.expr(e, caller);
                    }
                }
            }
            "signature" => {
                if let Some(e) = field(node, "expression") {
                    self.expr(e, caller);
                }
            }
            // Without OverloadedRecordDot `p.f` and `(.f)` are compositions: `.` and `f` are
            // references (the grammar always reads them as record selections).
            "projection" | "projection_selector" => {
                if let Some(e) = field(node, "expression") {
                    self.expr(e, caller);
                }
                if !self.record_dot {
                    let mut cursor = node.walk();
                    let dot = node.children(&mut cursor).find(|c| c.kind() == ".");
                    if let Some(dot) = dot {
                        let section = node.kind() == "projection_selector";
                        self.site(dot, if section { "section" } else { "infix" }, if section { 1 } else { 2 }, caller);
                    }
                    if let Some(f) = field(node, "field") {
                        let var = if f.kind() == "variable" { Some(f) } else { named(f).into_iter().find(|v| v.kind() == "variable") };
                        if let Some(var) = var {
                            self.site(var, "reference", 0, caller);
                        }
                    }
                }
            }
            "quasiquote" | "field_name" | "th_quoted_name" | "label" | "implicit_variable" | "literal" | "constructor" | "type_application" | "explicit_type" => {}
            "local_binds" => {
                self.local_binds(node, caller);
                self.scopes.pop();
            }
            _ => {
                for child in named(node) {
                    self.expr(child, caller);
                }
            }
        }
    }

    fn alternative(&mut self, node: Node, caller: Option<usize>) {
        let mut vars = Vec::new();
        if let Some(p) = field(node, "pattern") {
            self.pattern(p, caller, &mut vars);
        }
        if let Some(ps) = field(node, "patterns") {
            for p in named(ps) {
                self.pattern(p, caller, &mut vars);
            }
        }
        self.scopes.push(vars.into_iter().map(|v| (v, None)).collect());
        self.rhs(node, caller);
        self.scopes.pop();
    }

    /// `do` statements bind for the statements after them (`rec`: for the whole block).
    fn statements(&mut self, node: Node, caller: Option<usize>) {
        let statements: Vec<Node> = named(node).into_iter().filter(|s| !matches!(s.kind(), "do_module")).collect();
        let mut pushed = 0;
        if node.kind() == "rec" || self.source[node.start_byte()..].starts_with(b"mdo") {
            let vars = self.recursive_names(&statements);
            self.scopes.push(vars.into_iter().map(|v| (v, None)).collect());
            pushed += 1;
        }
        for s in statements {
            match s.kind() {
                "bind" => {
                    if let Some(e) = field(s, "expression") {
                        self.expr(e, caller);
                    }
                    let mut vars = Vec::new();
                    if let Some(p) = field(s, "pattern") {
                        self.pattern(p, caller, &mut vars);
                    }
                    self.scopes.push(vars.into_iter().map(|v| (v, None)).collect());
                    pushed += 1;
                }
                "let" => {
                    if let Some(b) = field(s, "binds") {
                        self.local_binds(b, caller);
                        pushed += 1;
                    }
                }
                // `rec { x <- e }`: x is bound in the block and after it
                "rec" => {
                    self.expr(s, caller);
                    let vars = self.recursive_names(&named(s));
                    self.scopes.push(vars.into_iter().map(|v| (v, None)).collect());
                    pushed += 1;
                }
                _ => self.expr(s, caller),
            }
        }
        for _ in 0..pushed {
            self.scopes.pop();
        }
    }

    /// The names the statements of a `rec` or `mdo` block bind.
    fn recursive_names(&self, statements: &[Node]) -> Vec<String> {
        let mut vars = Vec::new();
        for s in statements {
            match s.kind() {
                "bind" => {
                    if let Some(p) = field(*s, "pattern") {
                        self.pattern_vars(p, &mut vars);
                    }
                }
                "let" => {
                    for item in field(*s, "binds").map(named).unwrap_or_default().into_iter().filter(|i| matches!(i.kind(), "function" | "bind")) {
                        match self.binder(item) {
                            Some((name, _, _)) => vars.push(name),
                            None => field(item, "pattern").into_iter().for_each(|p| self.pattern_vars(p, &mut vars)),
                        }
                    }
                }
                "rec" => vars.extend(self.recursive_names(&named(*s))),
                _ => {}
            }
        }
        vars
    }

    /// Variables of a pattern without visiting its expressions.
    fn pattern_vars(&self, node: Node, vars: &mut Vec<String>) {
        match node.kind() {
            "variable" => vars.push(self.text(node)),
            "prefix_id" if self.is_var(node) => vars.push(self.split_name(node).1),
            "as" => {
                if let Some(b) = field(node, "bind") {
                    vars.push(self.text(b));
                }
                if let Some(p) = field(node, "pattern") {
                    self.pattern_vars(p, vars);
                }
            }
            "view_pattern" => {
                if let Some(p) = field(node, "pattern") {
                    self.pattern_vars(p, vars);
                }
            }
            "field_pattern" => match field(node, "pattern") {
                Some(p) => self.pattern_vars(p, vars),
                None => {
                    if let Some(n) = field(node, "field") {
                        vars.push(self.split_name(n).1);
                    }
                }
            },
            "record" => {
                for f in fields(node, "field") {
                    self.pattern_vars(f, vars);
                }
            }
            "signature" => {
                if let Some(p) = field(node, "pattern") {
                    self.pattern_vars(p, vars);
                }
            }
            _ => {
                for child in named(node) {
                    self.pattern_vars(child, vars);
                }
            }
        }
    }
}

/// Marker of a `T{..}` pattern whose constructor is not declared in the file.
const WILDCARD: &str = "{..}";

/// Cyclomatic complexity: case alternatives, guards, conditionals and boolean operators.
fn complexity(node: Node, builder: &mut ComplexityBuilder, source: &[u8]) {
    match node.kind() {
        "case" | "lambda_case" | "lambda_cases" | "conditional" | "multi_way_if" => {
            builder.add_branch();
            builder.enter_scope();
        }
        "alternative" | "guards" => builder.add_branch(),
        "operator" => {
            if matches!(node.utf8_text(source).unwrap_or(""), "&&" | "||") {
                builder.add_logical_operator();
            }
        }
        _ => {}
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        complexity(child, builder, source);
    }
    if matches!(node.kind(), "case" | "lambda_case" | "lambda_cases" | "conditional" | "multi_way_if") {
        builder.exit_scope();
    }
}

/// Module-scope resolution of the sites not bound locally.
fn resolve(model: &mut Model) {
    let mut top: HashMap<&str, Vec<Result<usize, &'static str>>> = HashMap::new();
    for (i, d) in model.decls.iter().enumerate() {
        match d.kind {
            "value" | "class_method" => top.entry(d.name.as_str()).or_default().push(Ok(i)),
            "data" | "newtype" => {
                for f in &d.fields {
                    top.entry(f.as_str()).or_default().push(Err("record_field"));
                }
            }
            _ => {}
        }
    }
    for v in &model.pattern_vars {
        top.entry(v.as_str()).or_default().push(Err("pattern_binding"));
    }
    let own = model.module.clone().unwrap_or_else(|| "Main".to_string());
    let resolutions: Vec<Result<usize, &'static str>> = model
        .sites
        .iter()
        .map(|site| {
            if site.resolution != Err("unresolved") {
                return site.resolution;
            }
            if site.qualifier.as_ref().is_some_and(|q| *q != own) {
                return Err("imported");
            }
            match top.get(site.name.as_str()).map(Vec::as_slice) {
                Some([one]) => *one,
                Some(many) if many.iter().all(|r| *r == Err("record_field")) => Err("record_field"),
                Some(_) => Err("ambiguous"),
                None => Err("imported"),
            }
        })
        .collect();
    for (site, resolution) in model.sites.iter_mut().zip(resolutions) {
        site.resolution = match resolution {
            Ok(target) if model.decls[target].alternative => Err("ambiguous"),
            other => other,
        };
    }
}

