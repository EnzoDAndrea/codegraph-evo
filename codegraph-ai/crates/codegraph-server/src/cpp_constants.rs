// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! the value of a constant expression, as `if constexpr`, `requires` and the arguments of a template write it:
//! numbers and their operators, `sizeof...(Ts)`, `sizeof` of a number, the parameters of the template, the constants of a class
//! (`Traits<T>::size`, also through `std::integral_constant`), of a namespace and of a macro. None: not known.

use super::instances::{lookup, parts, unsure, Arg, Scope, Types};

const DEPTH: usize = 10;

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Number(i128),
    /// a name with its scopes and arguments (`Traits<T>::size`)
    Name(String),
    Sign(&'static str),
}

const SIGNS: [&str; 22] = ["<=>", "<<", ">>", "<=", ">=", "==", "!=", "&&", "||", "+", "-", "*", "/", "%", "<", ">", "!", "(", ")", "&", "|", "^"];

fn number(text: &str) -> Option<i128> {
    let t = text.replace('\'', "").to_ascii_lowercase();
    if let Some(hex) = t.strip_prefix("0x") {
        return i128::from_str_radix(hex.trim_end_matches(['u', 'l', 'z']), 16).ok();
    }
    if let Some(bits) = t.strip_prefix("0b") {
        return i128::from_str_radix(bits.trim_end_matches(['u', 'l', 'z']), 2).ok();
    }
    t.trim_end_matches(['u', 'l', 'z']).parse().ok()
}

/// The end of the `<…>` that starts at `from`, when what is inside reads as arguments and not as a comparison.
fn arguments_end(text: &str, from: usize) -> Option<usize> {
    let (mut angles, mut rounds) = (0i32, 0i32);
    let mut last = ' ';
    for (i, c) in text[from..].char_indices() {
        match c {
            '(' | '[' | '{' => rounds += 1,
            ')' | ']' | '}' => {
                rounds -= 1;
                if rounds < 0 {
                    return None;
                }
            }
            '<' if rounds == 0 => angles += 1,
            '>' if rounds == 0 && last != '-' => {
                angles -= 1;
                if angles == 0 {
                    let next = text[from + i + 1..].trim_start().chars().next();
                    return next.is_none_or(|c| !c.is_ascii_alphanumeric() && c != '_').then_some(from + i + 1);
                }
            }
            '&' if last == '&' && rounds == 0 && angles > 0 && text[from + i + 1..].starts_with(' ') && !text[..from + i - 1].ends_with([' ', '>']) => {}
            ';' => return None,
            _ => {}
        }
        last = c;
    }
    None
}

fn tokens(text: &str) -> Option<Vec<Token>> {
    let mut out = Vec::new();
    let mut at = 0;
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    while at < text.len() {
        let rest = &text[at..];
        let c = rest.chars().next()?;
        if c.is_whitespace() {
            at += c.len_utf8();
            continue;
        }
        if c.is_ascii_digit() {
            let end = rest.find(|c| !word(c) && c != '\'').unwrap_or(rest.len());
            out.push(Token::Number(number(&rest[..end])?));
            at += end;
            continue;
        }
        if word(c) || rest.starts_with("::") {
            let mut end = at;
            loop {
                if text[end..].starts_with("::") {
                    end += 2;
                }
                end += text[end..].find(|c| !word(c)).unwrap_or(text.len() - end);
                if text[end..].trim_start().starts_with('<') {
                    let open = end + text[end..].len() - text[end..].trim_start().len();
                    if let Some(close) = arguments_end(text, open) {
                        end = close;
                    }
                }
                if !text[end..].starts_with("::") {
                    break;
                }
            }
            let name = text[at..end].trim();
            at = end;
            match name {
                "true" => out.push(Token::Number(1)),
                "false" => out.push(Token::Number(0)),
                "not" => out.push(Token::Sign("!")),
                "and" => out.push(Token::Sign("&&")),
                "or" => out.push(Token::Sign("||")),
                "sizeof" | "alignof" => {
                    // `sizeof...(Ts)`, `sizeof(T)`: kept as one name
                    let after = text[at..].trim_start();
                    let dots = after.starts_with("...");
                    let list = after.trim_start_matches("...").trim_start();
                    let end = list.starts_with('(').then(|| {
                        let mut depth = 0;
                        list.char_indices().find_map(|(i, c)| { depth += match c { '(' => 1, ')' => -1, _ => 0 }; (depth == 0).then_some(i) })
                    }).flatten()?;
                    out.push(Token::Name(format!("{name}{}({})", if dots { "..." } else { "" }, list[1..end].trim())));
                    at = text.len() - list.len() + end + 1;
                }
                _ => out.push(Token::Name(name.to_owned())),
            }
            continue;
        }
        let sign = SIGNS.iter().find(|s| rest.starts_with(**s))?;
        out.push(Token::Sign(sign));
        at += sign.len();
    }
    Some(out)
}

/// The size of a type of the language on a 64-bit machine; only the ones that are the same on all.
fn size(t: &str) -> Option<i128> {
    let shape = parts(t)?;
    if shape.pointers > 0 {
        return Some(8);
    }
    Some(match shape.base.as_str() {
        "bool" | "char" | "signed char" | "unsigned char" | "int8_t" | "uint8_t" | "char8_t" | "std::byte" => 1,
        "short" | "unsigned short" | "int16_t" | "uint16_t" | "char16_t" => 2,
        "int" | "unsigned int" | "int32_t" | "uint32_t" | "float" | "char32_t" => 4,
        "long long" | "unsigned long long" | "int64_t" | "uint64_t" | "double" => 8,
        _ => return None,
    })
}

/// The expression is a condition (`a == b`, `!x`), not a number.
pub(super) fn boolean(text: &str) -> bool {
    let text = text.trim();
    // (the parentheses around all of it)
    if let Some(inner) = text.strip_prefix('(').and_then(|t| t.strip_suffix(')')).filter(|t| t.chars().try_fold(0i32, |d, c| match c { '(' => Some(d + 1), ')' if d == 0 => None, ')' => Some(d - 1), _ => Some(d) }) == Some(0)) {
        return boolean(inner);
    }
    let Some(all) = tokens(text) else { return false };
    let mut depth = 0;
    let top: Vec<&str> = all.iter().filter_map(|t| match t {
        Token::Sign("(") => { depth += 1; None }
        Token::Sign(")") => { depth -= 1; None }
        Token::Sign(s) if depth == 0 => Some(*s),
        _ => None,
    }).collect();
    top.iter().any(|s| matches!(*s, "||" | "&&" | "==" | "!=" | "<=" | ">=" | "<" | ">")) || top.first() == Some(&"!") && top.iter().all(|s| *s == "!")
}

struct Reading<'a, 't> {
    types: &'t Types<'a>,
    scope: &'t Scope,
    depth: usize,
    tokens: Vec<Token>,
    at: usize,
}

impl Reading<'_, '_> {
    fn sign(&mut self, signs: &[&'static str]) -> Option<&'static str> {
        match self.tokens.get(self.at) {
            Some(Token::Sign(s)) if signs.contains(s) => {
                self.at += 1;
                Some(s)
            }
            _ => None,
        }
    }

    /// Outer None: not an expression; inner: not known.
    fn level(&mut self, of: usize) -> Option<Option<i128>> {
        const LEVELS: [&[&str]; 10] = [&["||"], &["&&"], &["|"], &["^"], &["&"], &["==", "!="], &["<=", ">=", "<", ">"], &["<<", ">>"], &["+", "-"], &["*", "/", "%"]];
        if of == LEVELS.len() {
            return self.one();
        }
        let mut left = self.level(of + 1)?;
        while let Some(sign) = self.sign(LEVELS[of]) {
            let right = self.level(of + 1)?;
            left = match (sign, left, right) {
                ("||", Some(a), _) | ("||", _, Some(a)) if a != 0 => Some(1),
                ("&&", Some(0), _) | ("&&", _, Some(0)) | ("*", Some(0), _) | ("*", _, Some(0)) => Some(0),
                (_, Some(a), Some(b)) => match sign {
                    "||" | "&&" => Some(i128::from(if sign == "||" { a != 0 || b != 0 } else { a != 0 && b != 0 })),
                    "|" => Some(a | b),
                    "^" => Some(a ^ b),
                    "&" => Some(a & b),
                    "==" => Some(i128::from(a == b)),
                    "!=" => Some(i128::from(a != b)),
                    "<=" => Some(i128::from(a <= b)),
                    ">=" => Some(i128::from(a >= b)),
                    "<" => Some(i128::from(a < b)),
                    ">" => Some(i128::from(a > b)),
                    "<<" => u32::try_from(b).ok().filter(|b| *b < 64).map(|b| a << b),
                    ">>" => u32::try_from(b).ok().filter(|b| *b < 64).map(|b| a >> b),
                    "+" => a.checked_add(b),
                    "-" => a.checked_sub(b),
                    "*" => a.checked_mul(b),
                    "/" => a.checked_div(b),
                    _ => a.checked_rem(b),
                },
                _ => None,
            };
        }
        Some(left)
    }

    fn one(&mut self) -> Option<Option<i128>> {
        if let Some(sign) = self.sign(&["!", "-", "+"]) {
            let v = self.one()?;
            return Some(v.map(|v| match sign { "!" => i128::from(v == 0), "-" => -v, _ => v }));
        }
        if self.sign(&["("]).is_some() {
            let v = self.level(0)?;
            self.sign(&[")"])?;
            return Some(v);
        }
        let token = self.tokens.get(self.at)?.clone();
        self.at += 1;
        match token {
            Token::Number(n) => Some(Some(n)),
            Token::Name(name) => {
                // (a call, `f(x)`, is not computed)
                if matches!(self.tokens.get(self.at), Some(Token::Sign("("))) {
                    return None;
                }
                Some(self.types.named_constant(&name, self.scope, self.depth))
            }
            Token::Sign(_) => None,
        }
    }
}

impl Types<'_> {
    /// The value of the constant expression `text` read in `scope`.
    pub fn constant(&self, text: &str, scope: &Scope, depth: usize) -> Option<i128> {
        if depth > DEPTH || text.len() > 2000 || text.contains(['"', '{', ';']) {
            return None;
        }
        let tokens = tokens(text)?;
        let mut reading = Reading { types: self, scope, depth, tokens, at: 0 };
        let found = reading.level(0)?;
        if reading.at == reading.tokens.len() { found } else { None }
    }

    fn named_constant(&self, name: &str, scope: &Scope, depth: usize) -> Option<i128> {
        let given = |arg: &str| arg.strip_prefix('=').and_then(|v| match v { "true" => Some(1), "false" => Some(0), _ => v.strip_prefix('-').map_or_else(|| number(v), |v| number(v).map(|n| -n)) });
        if let Some(inner) = name.strip_prefix("sizeof...(").and_then(|r| r.strip_suffix(')')) {
            return match lookup(&scope.env, inner.trim()).cloned().or_else(|| lookup(&self.environment(&scope.path), inner.trim()).cloned())? {
                Arg::Pack(all) if !all.iter().any(|t| t.ends_with("...")) => Some(all.len() as i128),
                _ => None,
            };
        }
        if let Some(inner) = name.strip_prefix("sizeof(").and_then(|r| r.strip_suffix(')')) {
            return size(&self.canonical(inner, scope, depth + 1)?);
        }
        if depth > DEPTH || name.split('<').next().is_some_and(|head| head.contains('(')) {
            return None;
        }
        // a parameter of the template
        if let Some(arg) = lookup(&scope.env, name).cloned().or_else(|| (!name.contains(':')).then(|| lookup(&self.environment(&scope.path), name).cloned()).flatten()) {
            return match arg { Arg::One(t) => given(&t), _ => None };
        }
        if let Some(leaf) = name.trim_start_matches("::").strip_prefix("std::") {
            // `std::is_same<A, B>::value`
            let shown = leaf.strip_suffix("::value").map_or_else(|| name.to_owned(), |t| {
                let open = t.find('<').unwrap_or(t.len());
                format!("std::{}_v{}", &t[..open], &t[open..])
            });
            return self.library_condition(&shown, scope, depth + 1).map(i128::from);
        }
        // `stl::is_empty_v<T>`
        let head = name.split('<').next().unwrap_or(name);
        if let Some((space, leaf)) = head.trim_start_matches("::").rsplit_once("::") {
            let std = super::instances::levels_of(&scope.path).into_iter().find_map(|level| {
                let whole = if level.is_empty() { space.to_owned() } else { format!("{level}::{space}") };
                self.view.directives.reexported(self.view.visible, &whole, leaf)
            }).filter(|written| written.trim_start_matches("::").starts_with("std::"));
            if let Some(written) = std {
                return self.named_constant(&format!("{}{}", written.trim_start_matches("::"), &name[head.len()..]), scope, depth + 1);
            }
        }
        if let Some((of, leaf)) = super::expressions::split_scope(name).filter(|(of, _)| !of.is_empty() && of != "::") {
            let t = self.canonical(&of, scope, depth + 1).filter(|t| !unsure(t));
            if let Some(found) = t.and_then(|t| self.class_constant(&t, &leaf, depth + 1)) {
                return Some(found);
            }
        } else {
            // a constant of the class or of one around it
            let mut level = scope.path.clone();
            while !level.is_empty() {
                if self.instance(&level).is_some() {
                    if let Some(found) = self.class_constant(&level, name, depth + 1) {
                        return Some(found);
                    }
                }
                level = super::instances::parent_of(&level);
            }
            // a macro with one meaning
            if let Some(body) = self.members.index.macro_values.get(name).cloned().flatten() {
                return self.constant(&body, &Scope::default(), depth + 1);
            }
        }
        // a constant of a namespace
        let plain = name.trim_start_matches("::");
        if plain.contains('<') {
            return None;
        }
        super::instances::levels_of(&scope.path).into_iter().find_map(|level| {
            let key = if level.is_empty() { plain.to_owned() } else { format!("{level}::{plain}") };
            let value = self.members.index.values.get(&key)?.clone()?;
            self.constant(&value, &Scope { path: if level.is_empty() { String::new() } else { format!("::{level}") }, env: Vec::new() }, depth + 1)
        })
    }

    /// `static constexpr int size = …;` of the class `t` or of a base, and the `value` of `std::integral_constant`.
    fn class_constant(&self, t: &str, leaf: &str, depth: usize) -> Option<i128> {
        if depth > DEPTH {
            return None;
        }
        if leaf == "value" {
            match t {
                "std::true_type" => return Some(1),
                "std::false_type" => return Some(0),
                _ => {}
            }
            if let Some((name, args)) = super::instances::library_parts(t).filter(|(name, _)| name.starts_with("std::")) {
                return match (name.as_str(), &args[..]) {
                    ("std::integral_constant", [_, v]) | ("std::bool_constant", [v]) => match v.strip_prefix('=')? { "true" => Some(1), "false" => Some(0), v => number(v) },
                    _ => None,
                };
            }
        }
        let here = self.instance(t)?;
        if let Some(field) = self.members.index.fields.get(&here.class).into_iter().flatten().find(|f| f.fixed && f.name == leaf) {
            return self.constant(field.value.as_deref()?, &Scope { path: t.to_owned(), env: Vec::new() }, depth + 1);
        }
        let bases = self.bases(t, 0);
        let known = bases.iter().all(Option::is_some);
        let found: Vec<i128> = bases.into_iter().flatten().filter_map(|b| self.class_constant(&b, leaf, depth + 1)).collect();
        match found[..] {
            [one] if known => Some(one),
            _ => None,
        }
    }
}
