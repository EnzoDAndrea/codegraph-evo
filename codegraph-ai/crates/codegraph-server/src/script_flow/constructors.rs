// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! a JavaScript function whose prototype the file
//! writes is a class. Its members are the functions and values given to `X.prototype`, its bases the prototypes put under it.
//! `this` in the functions of a property descriptor.
use super::ir::*;
use super::lower::*;
use codegraph_parser_api::tree_sitter::Node;
use std::collections::HashMap;

/// The value of parentheses and chained assignments.
fn innermost(mut n: Node) -> Node {
    loop {
        let inner = match n.kind() {
            "parenthesized_expression" => kids(n).into_iter().next(),
            "assignment_expression" => child(n, "right"),
            _ => None,
        };
        match inner {
            Some(k) => n = k,
            None => return n,
        }
    }
}

impl Lower {
    /// Gives a class to every function whose prototype the file writes, before its body is read.
    pub(super) fn ts_constructors(&mut self, root: Node) {
        let mut stack = vec![root];
        while let Some(n) = stack.pop() {
            let name = match n.kind() {
                "member_expression" if child(n, "property").is_some_and(|p| self.text(p) == "prototype") => child(n, "object"),
                "call_expression" if self.is_inherits(n) => child(n, "arguments").and_then(|a| kids(a).into_iter().next()),
                _ => None,
            };
            if let Some(name) = name.filter(|k| k.kind() == "identifier") {
                let text = self.text(name);
                if let Some(at) = self.ts_declaring(name, &text).filter(|at| !self.class_at.contains_key(at)) {
                    // (not a `class`, nor an `async function`)
                    if let Some(word) = root.descendant_for_byte_range(at, at + 1).filter(|k| k.kind() == "function") {
                        let row = word.start_position().row as u32 + 1;
                        let class = self.u.classes.len() as ClassId;
                        let scope = self.new_scope(ScopeKind::Class(class));
                        self.u.classes.push(Class {
                            name: text,
                            lines: (row, row),
                            scope,
                            interface: false,
                            tparams: Vec::new(),
                            bases: Vec::new(),
                            base_types: Vec::new(),
                            open_bases: false,
                            methods: HashMap::new(),
                            fields: HashMap::new(),
                            maker: None,
                        });
                        self.class_at.insert(at, class);
                    }
                }
            }
            stack.extend(kids(n));
        }
        self.made = self.u.classes.len();
    }

    /// `util.inherits(X, P)`, `inherits(X, P)`
    fn is_inherits(&self, call: Node) -> bool {
        child(call, "function").is_some_and(|f| match f.kind() {
            "identifier" => self.text(f) == "inherits",
            "member_expression" => child(f, "property").is_some_and(|p| self.text(p) == "inherits"),
            _ => false,
        }) && child(call, "arguments").is_some_and(|a| kids(a).len() == 2)
    }

    /// The first byte of the function or class a name stands for where it is used, when one declaration gives it.
    fn ts_declaring(&mut self, usage: Node, name: &str) -> Option<usize> {
        let mut at = usage.parent();
        while let Some(n) = at {
            if matches!(n.kind(), "program" | "statement_block") || child(n, "parameters").is_some() || child(n, "parameter").is_some() {
                let key = (n.id(), name.to_owned());
                let found = match self.declared.get(&key) {
                    Some(found) => *found,
                    None => {
                        let found = self.ts_declared_in(n, name);
                        self.declared.insert(key, found);
                        found
                    }
                };
                if let Some(found) = found {
                    return found;
                }
            }
            at = n.parent();
        }
        None
    }

    fn ts_declared_in(&self, block: Node, name: &str) -> Option<Option<usize>> {
        let named = |n: Node| {
            let mut stack = vec![n];
            while let Some(k) = stack.pop() {
                if matches!(k.kind(), "identifier" | "shorthand_property_identifier_pattern") && self.text(k) == name {
                    return true;
                }
                stack.extend(kids(k));
            }
            false
        };
        if !matches!(block.kind(), "program" | "statement_block") {
            // a function: its parameters, then its own name
            if child(block, "parameters").or_else(|| child(block, "parameter")).is_some_and(named) {
                return Some(None);
            }
            let own = block.kind() == "function_expression" && child(block, "name").is_some_and(|k| self.text(k) == name);
            return own.then(|| Some(block.start_byte()));
        }
        let mut found: Option<Option<usize>> = None;
        for statement in kids(block) {
            let statement = if statement.kind() == "export_statement" { child(statement, "declaration").unwrap_or(statement) } else { statement };
            let here = match statement.kind() {
                "function_declaration" | "class_declaration" => child(statement, "name").filter(|k| self.text(*k) == name).map(|_| Some(statement.start_byte())),
                "generator_function_declaration" => child(statement, "name").filter(|k| self.text(*k) == name).map(|_| None),
                "variable_declaration" | "lexical_declaration" => kids(statement).into_iter().filter(|d| child(*d, "name").is_some_and(named)).map(|d| {
                    let value = child(d, "value").map(innermost).filter(|v| matches!(v.kind(), "function_expression" | "class"));
                    value.filter(|_| child(d, "name").is_some_and(|k| k.kind() == "identifier")).map(|v| v.start_byte())
                }).next(),
                "import_statement" if named(statement) => Some(None),
                _ => None,
            };
            if let Some(here) = here {
                // two declarations: none is the one
                found = Some(if found.is_none() { here } else { None });
            }
        }
        found
    }

    /// The class of `X` in `X.prototype`.
    fn ts_prototype_class(&mut self, n: Node) -> Option<ClassId> {
        if n.kind() != "member_expression" || child(n, "property").is_none_or(|p| self.text(p) != "prototype") {
            return None;
        }
        let object = child(n, "object").filter(|o| o.kind() == "identifier")?;
        let name = self.text(object);
        let at = self.ts_declaring(object, &name)?;
        self.class_at.get(&at).copied()
    }

    /// `X.prototype.m`, `X.prototype['m']`: the class and the member; `X.prototype`: the class.
    pub(super) fn ts_prototype_member(&mut self, left: Node) -> Option<(ClassId, Option<String>)> {
        if let Some(class) = self.ts_prototype_class(left) {
            return Some((class, None));
        }
        let class = child(left, "object").and_then(|o| self.ts_prototype_class(o))?;
        let name = match left.kind() {
            "member_expression" => self.text(child(left, "property")?),
            "subscript_expression" => {
                let index = child(left, "index")?;
                if index.kind() != "string" {
                    // `this` is told, the member is not
                    return Some((class, Some(ANY_MEMBER.to_owned())));
                }
                self.text(index).trim_matches(['\'', '"']).to_owned()
            }
            _ => return None,
        };
        Some((class, Some(name)))
    }

    /// Tells the functions of a value given to a prototype what `this` is, before the value is read.
    pub(super) fn ts_member_value(&mut self, class: ClassId, member: Option<&str>, value: Node, statement: Node) {
        let value = innermost(value);
        match (member, value.kind()) {
            (Some(member), "function_expression" | "generator_function" | "arrow_function" | "function") => {
                self.members_of.insert(value.start_byte(), (class, member.to_owned(), statement.start_position().row + 1));
            }
            (None, "object") => {
                self.receiver_of.insert(value.start_byte(), This::Class(class, false));
            }
            _ => {}
        }
    }

    /// A member of the class from `X.prototype.m = value`, its members or its base from `X.prototype = value`. `false`: the class
    /// is not told what the write gives, or declares the name itself.
    pub(super) fn ts_declare_member(&mut self, class: ClassId, member: Option<&str>, value: ExprId) -> bool {
        let mut at = value;
        while let E::Same(inner) = self.u.expr(at).kind {
            at = inner;
        }
        let made = !self.class_is_written(class);
        match (member, self.u.expr(at).kind.clone()) {
            (Some("constructor"), _) => made,
            (Some(ANY_MEMBER), _) => false,
            (Some("__proto__"), _) => made && self.ts_base(class, Some(at)),
            (Some(name), kind) => {
                if !made && self.ts_own(class, name) {
                    return false;
                }
                let of = &mut self.u.classes[class as usize];
                match kind {
                    E::Func(f) => of.methods.entry(name.to_owned()).or_default().push(f),
                    _ => of.fields.entry(name.to_owned()).or_default().push(Self::member_field(value)),
                }
                true
            }
            (None, _) if !made => false,
            (None, E::Object(o)) => self.ts_declare_object(class, o),
            (None, E::Call { callee, args, .. }) => {
                let create = matches!(&self.u.expr(callee).kind, E::Attr(o, name) if name == "create" && matches!(&self.u.expr(*o).kind, E::Name(n) if n == "Object"));
                // `Object.create(P.prototype, { constructor: … })`
                let plain = args.get(1).is_none_or(|a| matches!(self.u.expr(a.value).kind, E::Object(o)
                    if self.u.objects[o as usize].over.is_empty() && self.u.objects[o as usize].props.keys().all(|k| k == "constructor")));
                let base = args.first().filter(|a| create && plain && !a.spread).map(|a| a.value);
                self.ts_base(class, base)
            }
            // `X.prototype = new P()`
            (None, E::New { callee, .. }) => {
                self.ts_add_base(class, callee);
                true
            }
            (None, _) => self.ts_base(class, Some(at)),
        }
    }

    /// The class was written with `class`.
    fn class_is_written(&self, class: ClassId) -> bool {
        class as usize >= self.made
    }

    fn ts_own(&self, class: ClassId, name: &str) -> bool {
        let of = &self.u.classes[class as usize];
        of.methods.contains_key(name) || of.fields.get(name).is_some_and(|all| all.iter().any(|f| !f.assigned))
    }

    fn member_field(value: ExprId) -> Field {
        Field { ty: None, value: Some(value), path: Vec::new(), is_static: false, assigned: false, func: None, at: 0, block: 0 }
    }

    /// The members of an object literal put on the prototype.
    fn ts_declare_object(&mut self, class: ClassId, object: ObjId) -> bool {
        let of = &self.u.objects[object as usize];
        if of.open || !of.over.is_empty() {
            self.u.classes[class as usize].open_bases = true;
            return false;
        }
        let mut names: Vec<String> = of.props.keys().filter(|k| *k != "constructor").cloned().collect();
        names.sort_unstable();
        for name in names {
            let (function, value) = match self.u.objects[object as usize].props[&name] {
                Prop::Func(f) => (Some(f), None),
                Prop::Value(e) => (None, Some(e)),
            };
            if name == "__proto__" {
                self.ts_base(class, value);
                continue;
            }
            let of = &mut self.u.classes[class as usize];
            if let Some(f) = function {
                of.methods.entry(name.clone()).or_default().push(f);
            }
            if let Some(e) = value {
                of.fields.entry(name).or_default().push(Self::member_field(e));
            }
        }
        true
    }

    /// `P.prototype` put under the prototype of the class; any other value leaves the base unknown.
    fn ts_base(&mut self, class: ClassId, value: Option<ExprId>) -> bool {
        match value.map(|v| self.u.expr(v).kind.clone()) {
            Some(E::Attr(base, name)) if name == "prototype" => {
                self.ts_add_base(class, base);
                true
            }
            _ => {
                self.u.classes[class as usize].open_bases = true;
                false
            }
        }
    }

    fn ts_add_base(&mut self, class: ClassId, base: ExprId) {
        let key = super::eval::key_of(&self.u, base);
        let known = &self.u.classes[class as usize].bases;
        if key.is_some() && known.iter().any(|(b, _)| super::eval::key_of(&self.u, *b) == key) {
            return;
        }
        // two different bases: which one stays is not told
        let several = !known.is_empty();
        let of = &mut self.u.classes[class as usize];
        if several {
            of.bases.clear();
            of.open_bases = true;
        } else if !of.open_bases {
            of.bases.push((base, Vec::new()));
        }
    }

    /// `util.inherits(X, P)`
    pub(super) fn ts_inherits(&mut self, function: Node, args: &[Arg], list: Option<Node>) {
        let (Some(call), [_, base]) = (function.parent(), args) else { return };
        if self.u.lang != Lang::JavaScript || !self.is_inherits(call) || base.spread {
            return;
        }
        let Some(name) = list.map(kids).and_then(|k| k.first().copied()).filter(|k| k.kind() == "identifier") else { return };
        let text = self.text(name);
        if let Some(class) = self.ts_declaring(name, &text).and_then(|at| self.class_at.get(&at).copied()).filter(|c| !self.class_is_written(*c)) {
            self.ts_add_base(class, base.value);
        }
    }

    /// The class whose prototype the first argument of `Object.assign(X.prototype, …)` or `Object.setPrototypeOf(X.prototype, …)`
    /// is. The functions of a descriptor run on the object that gets the property.
    pub(super) fn ts_receivers(&mut self, function: Node, list: Option<Node>) -> Option<ClassId> {
        if function.kind() != "member_expression" || !child(function, "object").is_some_and(|o| matches!(self.text(o).as_str(), "Object" | "Reflect")) {
            return None;
        }
        let method = self.text(child(function, "property")?);
        let nodes = kids(list?);
        let target = *nodes.first()?;
        let class = self.ts_prototype_class(target);
        let receiver = match (class, target.kind()) {
            (Some(c), _) => This::Class(c, false),
            (None, "this") => self.this,
            _ => This::Unknown,
        };
        match method.as_str() {
            "assign" => {
                if let Some(c) = class {
                    for n in nodes[1..].iter().filter(|n| n.kind() == "object") {
                        self.receiver_of.insert(n.start_byte(), This::Class(c, false));
                    }
                }
            }
            "defineProperty" => {
                if let Some(n) = nodes.get(2).filter(|n| n.kind() == "object") {
                    self.receiver_of.insert(n.start_byte(), receiver);
                }
            }
            "defineProperties" | "create" => {
                let receiver = if method == "create" { This::Unknown } else { receiver };
                for pair in nodes.get(1).filter(|n| n.kind() == "object").map(|n| kids(*n)).unwrap_or_default() {
                    if let Some(v) = child(pair, "value").filter(|v| v.kind() == "object") {
                        self.receiver_of.insert(v.start_byte(), receiver);
                    }
                }
            }
            "setPrototypeOf" => {}
            _ => return None,
        }
        class.filter(|_| self.u.lang == Lang::JavaScript)
    }

    /// What `Object.assign(X.prototype, …)` and `Object.setPrototypeOf(X.prototype, P.prototype)` tell of the class; `first` is the
    /// first write recorded for the call.
    pub(super) fn ts_declare_all(&mut self, class: ClassId, method: &str, args: &[Arg], first: usize) {
        if self.class_is_written(class) {
            return;
        }
        match method {
            "assign" => {
                for (i, a) in args[1..].iter().enumerate() {
                    let declares = match self.u.expr(a.value).kind {
                        E::Object(o) if !a.spread => self.ts_declare_object(class, o),
                        _ => false,
                    };
                    if let Some(w) = self.u.writes.get_mut(first + i) {
                        w.declares = declares;
                    }
                }
            }
            "setPrototypeOf" => {
                let declares = self.ts_base(class, args.get(1).map(|a| a.value));
                self.u.writes[first..].iter_mut().for_each(|w| w.declares = declares);
            }
            _ => {}
        }
    }
}
