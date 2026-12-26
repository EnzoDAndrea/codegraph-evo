// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! the receivers of the calls, as far as the source writes their type. After the declarations are
//! read, the tokens before the name of a call `r.m(…)` give the path `r` (names, fields, calls, constructions, casts); a
//! local is replaced by the type or by the value of the binding in force where the call stands. A name rebound without a
//! written type, a closure or loop variable and any other form have no path: the call stays as it was.
use crate::lexer::{Kind, Token};
use crate::model::{Model, Operator, Receiver};
use serde_json::{json, Value};

const MODIFIERS: &[&str] = &["public", "protected", "private", "static", "final", "transient", "volatile", "synchronized", "abstract", "native", "strictfp"];
const NOT_NAMES: &[&str] = &["new", "return", "in", "as", "instanceof", "else", "throw", "case", "assert", "if", "while", "for", "switch", "do", "try", "catch", "null", "true", "false"];
const MAX_DEPTH: usize = 8;

/// A name bound in a method: from which token to which it is in force.
struct Binding {
    name: String,
    at: usize,
    scope: (usize, usize),
    /// the written type
    ty: Option<String>,
    /// the tokens of the initial value of an untyped declaration
    init: Option<(usize, usize)>,
    /// an element of a collection: the last token of the collection, the method the closure is given to (`for`: a loop),
    /// the position of the parameter and their number
    item: Option<(usize, String, usize, usize)>,
}

impl Binding {
    fn new(name: &str, at: usize, scope: (usize, usize)) -> Self {
        Binding { name: name.to_owned(), at, scope, ty: None, init: None, item: None }
    }
}

/// The operators a class can define, and the method each one calls.
const OPERATORS: &[(&str, &str)] = &[("+", "plus"), ("-", "minus"), ("*", "multiply"), ("/", "div"), ("%", "mod"), ("**", "power"), ("<<", "leftShift"), ("|", "or"), ("&", "and"), ("^", "xor")];

struct Scan<'a> {
    t: &'a [Token],
    /// the partner of each bracket
    partner: Vec<Option<usize>>,
}

impl Scan<'_> {
    fn new(t: &[Token]) -> Scan<'_> {
        let mut partner = vec![None; t.len()];
        let mut open: Vec<(usize, &str)> = Vec::new();
        for (i, tok) in t.iter().enumerate().filter(|(_, tok)| tok.kind == Kind::Op) {
            match tok.text.as_str() {
                "(" | "[" | "{" => open.push((i, tok.text.as_str())),
                ")" | "]" | "}" => {
                    if let Some((o, _)) = open.pop() {
                        partner[o] = Some(i);
                        partner[i] = Some(o);
                    }
                }
                _ => {}
            }
        }
        Scan { t, partner }
    }

    fn text(&self, i: usize) -> &str {
        self.t.get(i).filter(|t| t.kind != Kind::Str).map_or("", |t| t.text.as_str())
    }

    fn ident(&self, i: usize) -> bool {
        self.t.get(i).is_some_and(|t| t.kind == Kind::Ident)
    }

    /// The significant token before `i`.
    fn before(&self, i: usize) -> Option<usize> {
        (0..i).rev().find(|k| self.t[*k].kind != Kind::Newline)
    }

    fn after(&self, i: usize) -> Option<usize> {
        (i + 1..self.t.len()).find(|k| self.t[*k].kind != Kind::Newline)
    }

    fn is_dot(&self, i: usize) -> bool {
        matches!(self.text(i), "." | "?.")
    }

    /// The arguments between two brackets, `None` with a spread or a label.
    fn count(&self, open: usize, close: usize) -> Option<usize> {
        let mut n = 0;
        let mut any = false;
        let mut i = open + 1;
        while i < close {
            if self.t[i].kind != Kind::Newline {
                any = true;
            }
            match self.text(i) {
                "," => n += 1,
                "*" | "*:" | ":" => return None,
                "(" | "[" | "{" => i = self.partner[i]?,
                _ => {}
            }
            i += 1;
        }
        Some(if any { n + 1 } else { 0 })
    }

    /// The written type that ends at token `end`, with its type arguments.
    fn type_ending(&self, end: usize) -> Option<String> {
        let start = self.type_start(end)?;
        Some((start..=end).map(|k| self.text(k)).collect())
    }

    /// The first token of the written type that ends at token `end`.
    fn type_start(&self, end: usize) -> Option<usize> {
        let mut i = end;
        if self.text(i) == "]" && self.text(i.checked_sub(1)?) == "[" {
            i = i.checked_sub(2)?;
        }
        if self.text(i) == ">" {
            let mut depth = 0;
            loop {
                match self.text(i) {
                    ">" => depth += 1,
                    "<" => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    _ => {}
                }
                i = i.checked_sub(1)?;
            }
            i = i.checked_sub(1)?;
        }
        if !self.ident(i) || !self.text(i).starts_with(|c: char| c.is_uppercase()) {
            return None;
        }
        while i >= 2 && self.text(i - 1) == "." && self.ident(i - 2) {
            i -= 2;
        }
        Some(i)
    }

    /// The call a closure starting at token `open` is given to: the last token of its receiver, and its name.
    fn closure_call(&self, open: usize) -> Option<(usize, usize)> {
        let mut head = self.before(open)?;
        if self.text(head) == ")" {
            head = self.partner[head]?.checked_sub(1)?;
        } else if self.text(head) == "(" {
            head = head.checked_sub(1)?;
        }
        let dot = self.before(head).filter(|d| self.ident(head) && self.is_dot(*d))?;
        Some((self.before(dot)?, head))
    }

    /// The closures around a token of a method, each with the receiver and the name of the call it is given to; `None`
    /// when a brace is no such closure and no block of a statement.
    fn closures(&self, at: usize, from: usize) -> Option<Vec<(usize, usize)>> {
        let mut out = Vec::new();
        let mut k = at;
        while k > from {
            k -= 1;
            match self.text(k) {
                ")" | "]" | "}" => k = self.partner[k]?,
                "{" => {
                    let head = self.before(k)?;
                    if matches!(self.text(head), "else" | "try" | "finally" | "do") {
                        continue;
                    }
                    if self.text(head) == ")" {
                        let before = self.partner[head]?.checked_sub(1)?;
                        if matches!(self.text(before), "if" | "while" | "for" | "switch" | "catch" | "synchronized") {
                            continue;
                        }
                        // the body of the method itself
                        if self.partner[head] == Some(from) {
                            break;
                        }
                    }
                    out.push(self.closure_call(k)?);
                }
                _ => {}
            }
        }
        Some(out)
    }

    /// The names and written types of a parameter list between two tokens.
    fn parameters(&self, from: usize, to: usize) -> Option<Vec<(usize, Option<String>)>> {
        let mut out = Vec::new();
        let mut last: Option<usize> = None;
        let mut value = false;
        let mut close = |last: &mut Option<usize>| {
            if let Some(n) = last.take() {
                let ty = self.before(n).filter(|b| *b >= from).and_then(|b| self.type_ending(b));
                out.push((n, ty));
            }
        };
        let mut depth = 0;
        let mut i = from;
        while i < to {
            match self.text(i) {
                "(" | "[" | "{" => i = self.partner[i]?,
                "<" if !value => depth += 1,
                ">" if !value => depth -= 1,
                "," if depth == 0 => {
                    close(&mut last);
                    value = false;
                }
                "=" => value = true,
                _ if self.ident(i) && !value && depth == 0 => last = Some(i),
                _ => {}
            }
            i += 1;
        }
        close(&mut last);
        Some(out)
    }

    /// The end of the innermost `{ … }` around a token, within a limit.
    fn block_end(&self, i: usize, limit: usize) -> usize {
        let mut k = i;
        while k < limit {
            match self.text(k) {
                "{" | "(" | "[" => k = self.partner[k].unwrap_or(limit),
                "}" => return k,
                _ => {}
            }
            k += 1;
        }
        limit
    }

    fn bindings(&self, method: (usize, usize)) -> Vec<Binding> {
        let (from, to) = method;
        let mut out = Vec::new();
        if self.text(from) == "(" {
            let close = self.partner[from].unwrap_or(from);
            for (n, ty) in self.parameters(from + 1, close).unwrap_or_default() {
                out.push(Binding { ty, ..Binding::new(self.text(n), n, (from, to)) });
            }
        }
        for i in from..to {
            // `{ a, B b -> … }`
            if self.text(i) == "{" {
                let end = self.partner[i].unwrap_or(to);
                let mut k = i + 1;
                while k < end && !matches!(self.text(k), "->" | ";" | "{" | "}" | "(") {
                    k += 1;
                }
                let of = |index: usize, count: usize| self.closure_call(i).map(|(receiver, name)| (receiver, self.text(name).to_owned(), index, count));
                if self.text(k) == "->" {
                    let list = self.parameters(i + 1, k).unwrap_or_default();
                    let count = list.len();
                    for (index, (n, ty)) in list.into_iter().enumerate() {
                        out.push(Binding { ty, item: of(index, count), ..Binding::new(self.text(n), n, (i, end)) });
                    }
                } else if let Some(item) = of(0, 1) {
                    out.push(Binding { item: Some(item), ..Binding::new("it", i, (i, end)) });
                }
            }
            // `if (x instanceof T && …) …`: what follows the test is a `T`
            if self.text(i) == "instanceof" {
                out.extend(self.tested(i, to));
            }
            if !self.ident(i) || NOT_NAMES.contains(&self.text(i)) {
                continue;
            }
            let (Some(b), next) = (self.before(i), self.after(i).map_or("", |a| self.text(a))) else { continue };
            if b < from {
                continue;
            }
            let newline = self.t.get(i + 1).is_none_or(|t| t.kind == Kind::Newline);
            // `for (x in xs)`
            if next == "in" && self.text(b) == "(" {
                let item = self.partner[b].filter(|_| b > 0 && self.text(b - 1) == "for").and_then(|close| self.before(close)).map(|last| (last, "for".to_owned(), 0, 1));
                out.push(Binding { item, ..Binding::new(self.text(i), i, (i, self.block_end(self.header_end(i, from), to))) });
                continue;
            }
            let same_line = (b + 1..i).all(|k| self.t[k].kind != Kind::Newline);
            let untyped = matches!(self.text(b), "def" | "var" | "final");
            let ty = if same_line { self.type_ending(b) } else { None };
            if !untyped && (ty.is_none() || !(newline || matches!(next, "=" | ";" | "," | ")" | ":" | "in" | "}"))) {
                continue;
            }
            // `(T) x` and `f(T x)` of a parameter list already read are no declaration
            if out.iter().any(|o| o.at == i) {
                continue;
            }
            let init = (untyped && next == "=").then(|| self.after(i).and_then(|e| self.after(e))).flatten().map(|start| (start, self.value_end(start, to)));
            // the scope of a header variable (`for`, `catch`) runs past its parentheses
            let mut binding = Binding { ty, init, ..Binding::new(self.text(i), i, (i, self.block_end(self.header_end(i, from), to))) };
            // `for (def x : xs)`
            if untyped && next == ":" {
                let open = (from..i).rev().find(|k| self.text(*k) == "(").filter(|o| *o > 0 && self.text(o - 1) == "for");
                binding.item = open.and_then(|o| self.partner[o]).and_then(|c| self.before(c)).map(|last| (last, "for".to_owned(), 0, 1));
            }
            out.push(binding);
        }
        out
    }

    /// The name `x instanceof T` gives a type to, where the test holds: the rest of the condition and the statement of
    /// the `if`. Only a condition made of tests joined by `&&`.
    fn tested(&self, i: usize, to: usize) -> Option<Binding> {
        let name = self.before(i).filter(|n| self.ident(*n))?;
        let start = self.before(name).filter(|b| matches!(self.text(*b), "(" | "&&"))?;
        let mut open = start;
        while self.text(open) != "(" {
            open = open.checked_sub(1)?;
            match self.text(open) {
                ")" | "]" | "}" => open = self.partner[open]?,
                "||" | "?" => return None,
                _ => {}
            }
        }
        if open == 0 || self.text(open - 1) != "if" {
            return None;
        }
        let close = self.partner[open]?;
        let mut end = self.after(i)?;
        while end + 1 < close && !matches!(self.text(end + 1), "&&" | "||" | "?") {
            end += 1;
        }
        let ty = self.type_ending(end)?;
        if (end..close).any(|k| matches!(self.text(k), "||" | "?")) {
            return None;
        }
        let body = self.after(close)?;
        let last = if self.text(body) == "{" { self.partner[body]? } else { self.value_end(body, to) + 1 };
        let changed = (end..last).any(|k| self.text(k) == self.text(name) && self.ident(k) && self.after(k).is_some_and(|a| self.text(a) == "="));
        (!changed).then(|| Binding { ty: Some(ty), ..Binding::new(self.text(name), end, (end, last)) })
    }

    /// The operator at the top level between two tokens, when there is exactly one.
    fn operator(&self, from: usize, to: usize) -> Option<usize> {
        let mut found = None;
        let mut k = from;
        while k < to {
            if self.t[k].kind == Kind::Op {
                match self.text(k) {
                    "(" | "[" | "{" => k = self.partner[k]?,
                    "." | "?." => {}
                    _ if found.is_none() => found = Some(k),
                    _ => return None,
                }
            }
            k += 1;
        }
        found
    }

    /// The value between two tokens (both included), when the whole of it is a path.
    fn value(&self, from: usize, last: usize) -> Option<Vec<Value>> {
        // `(T) x`
        if self.text(from) == "(" {
            let close = self.partner[from]?;
            if close < last && self.type_start(close - 1) == Some(from + 1) && (self.ident(close + 1) || self.text(close + 1) == "(") {
                self.value(close + 1, last)?;
                return Some(vec![json!(["type", self.type_ending(close - 1)?])]);
            }
        }
        let (path, first) = self.path(last)?;
        (first == from).then_some(path)
    }

    /// The value in parentheses: a cast, a choice between two values, an operator of a class, a path.
    fn inside(&self, from: usize, last: usize) -> Option<Vec<Value>> {
        if let Some(cast) = (from..last).rev().find(|k| self.text(*k) == "as") {
            return (self.type_start(last) == Some(cast + 1)).then(|| self.type_ending(last)).flatten().map(|ty| vec![json!(["type", ty])]);
        }
        let mut top = Vec::new();
        let mut k = from;
        while k <= last {
            match self.text(k) {
                "(" | "[" | "{" => k = self.partner[k]?,
                "?" | ":" | "?:" => top.push(k),
                _ => {}
            }
            k += 1;
        }
        match top[..] {
            [q, c] if self.text(q) == "?" && self.text(c) == ":" => return Some(vec![json!(["either", self.value(self.after(q)?, self.before(c)?)?, self.value(self.after(c)?, last)?])]),
            [e] if self.text(e) == "?:" => return Some(vec![json!(["either", self.value(from, self.before(e)?)?, self.value(self.after(e)?, last)?])]),
            [] => {}
            _ => return None,
        }
        if let Some((op, name)) = self.operator(from, last).and_then(|op| Some((op, OPERATORS.iter().find(|(t, _)| *t == self.text(op))?.1))).filter(|(op, _)| *op > from) {
            let mut path = self.value(from, self.before(op)?)?;
            path.push(json!(["call", name, 1]));
            return Some(path);
        }
        self.value(from, last)
    }

    /// The end of the `( … )` around a token directly inside a header, else the token.
    fn header_end(&self, i: usize, from: usize) -> usize {
        let mut k = i;
        while k > from {
            k -= 1;
            match self.text(k) {
                "(" => return self.partner[k].map_or(i, |p| p + 1),
                "{" | "}" | ";" => return i,
                ")" => k = self.partner[k].unwrap_or(k),
                _ => {}
            }
        }
        i
    }

    /// The last token of the expression that starts at `start`: the line or statement ends it.
    fn value_end(&self, start: usize, limit: usize) -> usize {
        let mut k = start;
        let mut last = start;
        while k < limit {
            if self.t[k].kind == Kind::Newline {
                // a chain may go on with `.m()` on the next line
                match self.after(k) {
                    Some(a) if self.is_dot(a) => {}
                    _ => break,
                }
            } else if matches!(self.text(k), ";" | "}" | ",") {
                break;
            } else {
                if matches!(self.text(k), "(" | "[" | "{") {
                    k = self.partner[k].unwrap_or(limit);
                }
                last = k;
            }
            k += 1;
        }
        last
    }

    /// The path that ends at token `end`: its base and steps, and its first token.
    fn path(&self, end: usize) -> Option<(Vec<Value>, usize)> {
        let mut steps = Vec::new();
        let mut e = end;
        loop {
            let step = if self.text(e) == "]" {
                let open = self.partner[e]?;
                let one = !(open..e).any(|k| matches!(self.text(k), "," | ".." | "..<" | ":")) && e > open + 1;
                let of = open.checked_sub(1).filter(|h| self.ident(*h) && !NOT_NAMES.contains(&self.text(*h)) || matches!(self.text(*h), ")" | "]"));
                match of {
                    Some(head) if one => {
                        steps.push(json!(["index"]));
                        e = head;
                        continue;
                    }
                    Some(_) => return None,
                    // `[new T(), new T()]`
                    None => {
                        let mut types = std::collections::BTreeSet::new();
                        let mut from = open + 1;
                        let mut k = from;
                        while k <= e {
                            if k == e || self.text(k) == "," {
                                types.insert(self.before(k).filter(|l| *l >= from).and_then(|l| self.value(from, l)).filter(|p| p.len() == 1 && p[0][0] == "type").and_then(|p| p[0][1].as_str().map(str::to_owned)));
                                from = k + 1;
                            } else if matches!(self.text(k), "(" | "[" | "{") {
                                k = self.partner[k]?;
                            } else if self.text(k) == ":" {
                                return None;
                            }
                            k += 1;
                        }
                        let of = types.pop_first().flatten().filter(|_| types.is_empty());
                        steps.push(json!(["type", of.map_or("List".to_owned(), |t| format!("List<{t}>"))]));
                        steps.reverse();
                        return Some((steps, open));
                    }
                }
            } else if self.text(e) == ")" {
                let open = self.partner[e]?;
                let n = self.count(open, e);
                let head = open.checked_sub(1)?;
                // `new a.B<C>(…)`
                if let Some(ty) = self.type_ending(head) {
                    let mut k = head;
                    while k > 0 && (self.ident(k - 1) || matches!(self.text(k - 1), "." | "<" | ">" | ",")) && self.text(k) != "new" {
                        k -= 1;
                    }
                    if self.text(k) == "new" {
                        steps.push(json!(["type", ty]));
                        steps.reverse();
                        return Some((steps, k));
                    }
                }
                if self.ident(head) && !NOT_NAMES.contains(&self.text(head)) {
                    match self.before(head).filter(|d| self.is_dot(*d)) {
                        Some(dot) => {
                            steps.push(json!(["call", self.text(head), n?]));
                            e = self.before(dot)?;
                            continue;
                        }
                        None => json!(["own", self.text(head), n?]),
                    }
                } else {
                    let mut nested = self.inside(self.after(open)?, self.before(e)?)?;
                    nested.reverse();
                    steps.extend(nested);
                    steps.reverse();
                    return Some((steps, open));
                }
            } else if self.ident(e) && !NOT_NAMES.contains(&self.text(e)) {
                match self.before(e).filter(|d| self.is_dot(*d)) {
                    Some(dot) => {
                        steps.push(json!(["field", self.text(e)]));
                        e = self.before(dot)?;
                        continue;
                    }
                    None => match self.text(e) {
                        "this" => json!(["this"]),
                        "super" => return None,
                        name => json!(["name", name]),
                    },
                }
            } else {
                return None;
            };
            let first = if self.text(e) == ")" { self.partner[e]? - 1 } else { e };
            steps.push(step);
            steps.reverse();
            return Some((steps, first));
        }
    }

    /// The binding of a name in force at a token; `Err` when it has no provable type.
    fn bound<'b>(&self, bindings: &'b [Binding], name: &str, at: usize) -> Result<Option<&'b Binding>, ()> {
        let Some(b) = bindings.iter().filter(|b| b.name == name && b.scope.0 <= at && at < b.scope.1 && b.at <= at).max_by_key(|b| b.at) else { return Ok(None) };
        if b.ty.is_some() {
            return Ok(Some(b));
        }
        // an untyped name keeps its first value only when nothing else is assigned to it
        let assigned = (b.scope.0..b.scope.1).filter(|k| *k != b.at && self.text(*k) == name && self.ident(*k))
            .any(|k| self.after(k).is_some_and(|a| self.text(a).ends_with('=') && !matches!(self.text(a), "==" | "!=" | "<=" | ">=" | "===" | "!=="))
                && !self.before(k).is_some_and(|p| self.is_dot(p)));
        if b.init.is_none() && b.item.is_none() || assigned { Err(()) } else { Ok(Some(b)) }
    }

    /// every use of a variable that holds a collection reads it: `x.first()`, `x[0]`, `for (y in x)`. A change
    /// (`x << y`, `x[0] = y`, `x.add(y)`), a use as a value or a call that may change it takes the types of its elements away.
    fn only_read(&self, b: &Binding) -> bool {
        (b.scope.0..b.scope.1).filter(|k| *k != b.at && self.ident(*k) && self.text(*k) == b.name && !self.before(*k).is_some_and(|p| self.is_dot(p))).all(|k| {
            let Some(next) = self.after(k) else { return true };
            if self.is_dot(next) {
                return self.after(next).is_some_and(|m| READS.contains(&self.text(m)));
            }
            if self.text(next) == "[" {
                return self.partner[next].and_then(|c| self.after(c)).is_none_or(|a| !self.text(a).ends_with('=') || matches!(self.text(a), "==" | "!=" | "<=" | ">="));
            }
            self.text(next) == ")" && self.before(k).is_some_and(|p| matches!(self.text(p), "in" | ":"))
        })
    }

    /// The call stands in the closure of `use (Category) { … }`: a method of the category comes before those of the class.
    fn in_category(&self, at: usize, from: usize) -> bool {
        let mut k = at;
        while k > from {
            k -= 1;
            match self.text(k) {
                ")" | "]" | "}" => match self.partner[k] {
                    Some(open) => k = open,
                    None => return false,
                },
                "{" => {
                    let head = self.before(k).and_then(|h| if self.text(h) == ")" { self.partner[h]?.checked_sub(1) } else { Some(h) });
                    if head.is_some_and(|h| self.ident(h) && self.text(h) == "use" && !self.before(h).is_some_and(|d| self.is_dot(d))) {
                        return true;
                    }
                }
                "(" if k > 0 && self.ident(k - 1) && self.text(k - 1) == "use" => return true,
                _ => {}
            }
        }
        false
    }

    /// Replaces the local a path starts from by its type or by the path of its value.
    fn expand(&self, mut path: Vec<Value>, at: usize, bindings: &[Binding], depth: usize) -> Option<Vec<Value>> {
        if depth > MAX_DEPTH {
            return None;
        }
        if path.first().is_some_and(|b| b[0] == "either") {
            for i in [1, 2] {
                let one = path[0][i].as_array().cloned()?;
                path[0][i] = Value::Array(self.expand(one, at, bindings, depth + 1)?);
            }
            return Some(path);
        }
        let Some(name) = path.first().filter(|b| b[0] == "name").and_then(|b| b[1].as_str()).map(str::to_owned) else { return Some(path) };
        match self.bound(bindings, &name, at) {
            Err(()) => None,
            Ok(None) => Some(path),
            Ok(Some(b)) => {
                if let Some(ty) = &b.ty {
                    path[0] = json!(["type", ty]);
                    return Some(path);
                }
                if let Some((last, method, index, count)) = &b.item {
                    let (value, _) = self.path(*last)?;
                    let mut value = self.expand(value, b.at, bindings, depth + 1)?;
                    value.push(json!(["item", method, index, count]));
                    value.extend(path.drain(1..));
                    return Some(value);
                }
                let (first, last) = b.init?;
                // `[new T()]` gives the type of its elements while the list keeps them
                if self.text(first) == "[" && self.partner[first] == Some(last) && !self.only_read(b) {
                    return None;
                }
                let (value, start) = self.path(last)?;
                if start != first {
                    return None;
                }
                let mut value = self.expand(value, first, bindings, depth + 1)?;
                value.extend(path.drain(1..));
                Some(value)
            }
        }
    }
}

/// The members of a collection that change neither it nor a type of its elements, and do not hand it out.
const READS: &[&str] = &["for", "collect", "collectMany", "collectEntries", "find", "findAll", "findIndexOf", "findResult", "findResults", "any", "every", "sum", "max", "min", "toSorted",
    "toUnique", "groupBy", "countBy", "count", "split", "takeWhile", "dropWhile", "forEach", "each", "eachWithIndex", "reverseEach", "size", "isEmpty", "first", "last", "head", "tail",
    "init", "get", "getAt", "contains", "indexOf", "join", "take", "drop", "indices", "toString", "hashCode", "equals"];

/// what the file gives to classes through their metaclass: `E.metaClass.m = { … }`, `E.metaClass.static.m <<`,
/// `E.metaClass { … }`, `E.metaClass = …`, `E.mixin(…)`.
fn metaclass(scan: &Scan) -> Vec<(String, String)> {
    let mut out = std::collections::BTreeSet::new();
    for i in 2..scan.t.len() {
        if !scan.ident(i) || !matches!(scan.text(i), "metaClass" | "mixin") {
            continue;
        }
        let Some(head) = scan.before(i).filter(|d| scan.is_dot(*d)).and_then(|d| scan.before(d)) else { continue };
        let class = scan.type_ending(head).map(|c| c.rsplit('.').next().unwrap_or("").to_owned()).unwrap_or_default();
        if scan.text(i) == "mixin" {
            if scan.after(i).is_some_and(|n| scan.text(n) == "(" || scan.ident(n)) && !class.is_empty() {
                out.insert((class, "*".to_owned()));
            }
            continue;
        }
        let mut next = scan.after(i);
        let mut name = None;
        while let Some(member) = next.filter(|n| scan.is_dot(*n)).and_then(|n| scan.after(n)) {
            name = Some(member);
            next = scan.after(member);
            if scan.text(member) != "static" {
                break;
            }
        }
        let given = next.map_or("", |n| scan.text(n));
        match name {
            Some(n) if matches!(given, "=" | "<<") => {
                // `metaClass.'m' =`, `metaClass."get$x" =`
                let text = scan.t[n].text.trim_matches(['\'', '"']).to_owned();
                let literal = scan.t[n].kind == Kind::Ident || scan.t[n].kind == Kind::Str && !scan.t[n].interpolated;
                let special = matches!(text.as_str(), "invokeMethod" | "methodMissing");
                out.insert((class, if literal && !special { text } else { "*".to_owned() }));
            }
            None if matches!(given, "=" | "{" | "[") => {
                out.insert((class, "*".to_owned()));
            }
            Some(n) if scan.text(n) == "mixin" || given == "=" => {
                out.insert((class, "*".to_owned()));
            }
            _ => {}
        }
    }
    // the whole metaclass of one value: not known which
    out.into_iter().filter(|(class, name)| !class.is_empty() || name != "*").collect()
}

/// The result type written before the name of the method whose `(` is at token `paren`.
pub(crate) fn result(t: &[Token], paren: usize) -> Option<String> {
    let scan = Scan { t, partner: Vec::new() };
    let before = paren.checked_sub(2)?;
    if t[before].kind == Kind::Newline || MODIFIERS.contains(&scan.text(before)) {
        return None;
    }
    scan.type_ending(before)
}

/// The type of a field from the tokens `from..name`.
pub(crate) fn field_type(t: &[Token], from: usize, name: usize) -> Option<String> {
    (name > from).then(|| Scan { t, partner: Vec::new() }.type_ending(name - 1)).flatten()
}

/// What is known of the runtime type of each argument of a call: a literal, or a construction.
fn argument_types(scan: &Scan, open: usize) -> Option<Vec<Value>> {
    let close = scan.partner[open]?;
    let mut out = Vec::new();
    let mut from = open + 1;
    let mut k = from;
    while k <= close {
        if k == close || scan.text(k) == "," {
            let first = (from..k).find(|i| scan.t[*i].kind != Kind::Newline);
            let last = scan.before(k).filter(|l| *l >= from);
            if let (Some(first), Some(last)) = (first, last) {
                let one = &scan.t[first];
                out.push(match one.kind {
                    Kind::Str if first == last && !one.interpolated => json!("String"),
                    Kind::Num if first == last && one.text.chars().all(|c| c.is_ascii_digit()) => json!("int"),
                    Kind::Ident if first == last && matches!(one.text.as_str(), "true" | "false") => json!("boolean"),
                    Kind::Ident if one.text == "new" => scan.value(first, last).filter(|p| p.len() == 1).map_or(Value::Null, |p| json!({"new": p[0][1]})),
                    _ => Value::Null,
                });
            }
            from = k + 1;
        } else if matches!(scan.text(k), "(" | "[" | "{") {
            k = scan.partner[k]?;
        }
        k += 1;
    }
    Some(out)
}

/// Gives every call `r.m(…)` the path of its receiver, the closures it stands in and the known types of its arguments;
/// lists the operators applied to a value with a path.
pub(crate) fn receivers(t: &[Token], model: &mut Model) {
    let scan = Scan::new(t);
    let by_start: std::collections::HashMap<usize, usize> = t.iter().enumerate().map(|(i, t)| (t.start, i)).collect();
    let mut bindings: std::collections::HashMap<usize, Vec<Binding>> = std::collections::HashMap::new();
    // the body of a script is the whole file
    let span = |model: &Model, m: usize| if model.methods[m].tokens.1 > 0 { model.methods[m].tokens } else { (0, t.len()) };
    for c in 0..model.calls.len() {
        let call = &model.calls[c];
        let Some(&at) = by_start.get(&call.start) else { continue };
        if matches!(call.kind, "method" | "safe" | "ctor" | "this_ctor" | "super_ctor") {
            let head = if t[at].kind == Kind::Ident { (at..t.len()).find(|k| !scan.ident(*k) && !scan.is_dot(*k)) } else { None };
            model.calls[c].arg_types = head.filter(|h| scan.text(*h) == "(").and_then(|h| argument_types(&scan, h));
        }
        let call = &model.calls[c];
        let at_name = t[at].kind == Kind::Ident && t[at].text == call.name;
        let receiver = matches!(call.receiver, Receiver::Var(_) | Receiver::Expr) && matches!(call.kind, "method" | "safe");
        let bare = at_name && matches!(call.receiver, Receiver::Implicit) && matches!(call.kind, "method" | "safe");
        if !at_name || !receiver && !bare && call.closure_depth == 0 {
            continue;
        }
        let none = Vec::new();
        let known = match call.method {
            Some(m) => &*bindings.entry(m).or_insert_with(|| scan.bindings(span(model, m))),
            None => &none,
        };
        // `{ f -> f(1) }`: the parameter, not a method of that name (`def f(x) { … }` of a script is a method)
        let variable = |b: &Binding| !scan.after(b.at).is_some_and(|n| scan.text(n) == "(");
        if bare && known.iter().any(|b| b.name == t[at].text && b.scope.0 <= at && at < b.scope.1 && b.at < at && variable(b)) {
            model.calls[c].reason = Some("local_variable");
            continue;
        }
        if call.closure_depth > 0 && matches!(call.kind, "method" | "safe") && call.method.is_some_and(|m| scan.in_category(at, span(model, m).0)) {
            model.calls[c].reason = Some("category");
            continue;
        }
        // a closure given to a method of a collection runs with the same `this`
        if let Some(m) = call.method.filter(|_| call.closure_depth > 0) {
            let around = scan.closures(at, span(model, m).0).filter(|l| l.len() == call.closure_depth);
            model.calls[c].closures = around.and_then(|l| l.into_iter().map(|(receiver, name)| {
                let mut path = scan.expand(scan.path(receiver)?.0, receiver, known, 0)?;
                path.push(json!(["item", scan.text(name), 0, 1]));
                Some(Value::Array(path))
            }).collect());
        }
        if receiver {
            let Some(dot) = scan.before(at).filter(|d| scan.is_dot(*d)) else { continue };
            let Some((path, _)) = scan.before(dot).and_then(|e| scan.path(e)) else { continue };
            model.calls[c].path = scan.expand(path, at, known, 0);
        }
    }
    model.metaclass = metaclass(&scan);
    // `T.&m`, `x::m`
    for i in 1..t.len() {
        if !matches!(scan.text(i), ".&" | "::") {
            continue;
        }
        let Some(name) = scan.after(i).filter(|n| scan.ident(*n) && scan.text(*n) != "new") else { continue };
        let inside = |(from, to): (usize, usize)| from <= i && i < to;
        let method = (0..model.methods.len()).filter(|m| inside(span(model, *m)) && !(model.methods[*m].synthetic && model.methods[*m].tokens.1 == 0)).max_by_key(|m| span(model, *m).0);
        let Some(method) = method else { continue };
        let known = &*bindings.entry(method).or_insert_with(|| scan.bindings(span(model, method)));
        let Some((path, _)) = scan.before(i).and_then(|e| scan.path(e)) else { continue };
        let Some(path) = scan.expand(path, i, known, 0) else { continue };
        model.calls.push(crate::model::Call {
            class: model.methods[method].class, method: Some(method), kind: "method", name: scan.text(name).to_owned(), receiver: Receiver::Expr, args: Some(0),
            line: t[name].line, column: t[name].column, closure_depth: 0, start: t[name].start, end: t[name].end, fixed: true, enum_constant: false,
            path: Some(path), closures: None, arg_types: None, value: true, reason: None,
        });
    }
    for m in 0..model.methods.len() {
        let (from, to) = span(model, m);
        if model.methods[m].synthetic && model.methods[m].tokens.1 == 0 {
            continue;
        }
        for i in from..to {
            // `a + b` between two values, `a[i]`; an operator next to another one is left out
            let (left, name, first) = if scan.text(i) == "[" {
                let Some(close) = scan.partner[i].filter(|_| i > from) else { continue };
                match scan.path(close) {
                    Some((mut p, first)) if p.last().is_some_and(|s| s[0] == "index") => {
                        p.pop();
                        (p, "getAt", first)
                    }
                    _ => continue,
                }
            } else {
                let Some((_, name)) = OPERATORS.iter().find(|(op, _)| *op == scan.text(i)) else { continue };
                let Some((p, first)) = scan.before(i).filter(|b| *b > from).and_then(|b| scan.path(b)) else { continue };
                let starts = first == 0 || matches!(scan.text(first - 1), "(" | "[" | "{" | "=" | "," | ";" | "return" | "}") || t[first - 1].kind == Kind::Newline;
                if !starts {
                    continue;
                }
                (p, *name, first)
            };
            let known = &*bindings.entry(m).or_insert_with(|| scan.bindings((from, to)));
            if let Some(path) = scan.expand(left, i, known, 0).filter(|p| p[0][0] != "name") {
                model.operators.push(Operator { method: m, name, path, line: t[first].line, column: t[first].column, start: t[first].start, end: t[i].end });
            }
        }
    }
}
