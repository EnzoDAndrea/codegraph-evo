// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! whether the preprocessor
//! conditions around a call imply the condition of the branch holding a definition.
//! Conditions are boolean formulas over atoms: `defined(X)` (also `defined X`), a lone identifier
//! and any other operand run taken by its text (`X > 2`); `0`/`1` are constants. A formula with
//! unrecognized syntax, or more than [`MAX_ATOMS`] atoms overall, implies nothing.
use crate::evidence::BranchKey;
use std::cell::RefCell;
use std::collections::HashMap;

const MAX_ATOMS: usize = 12;

enum Expr {
    Const(bool),
    Atom(usize),
    Not(Box<Expr>),
    And(Box<Expr>, Box<Expr>),
    Or(Box<Expr>, Box<Expr>),
}

impl Expr {
    fn eval(&self, values: u32) -> bool {
        match self {
            Expr::Const(b) => *b,
            Expr::Atom(i) => values >> i & 1 == 1,
            Expr::Not(e) => !e.eval(values),
            Expr::And(a, b) => a.eval(values) && b.eval(values),
            Expr::Or(a, b) => a.eval(values) || b.eval(values),
        }
    }
}

fn tokens(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
        } else if c.is_ascii_alphanumeric() || c == '_' {
            let start = i;
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            out.push(chars[start..i].iter().collect());
        } else {
            let two: String = chars[i..(i + 2).min(chars.len())].iter().collect();
            if ["&&", "||", "!=", "==", "<=", ">=", "<<", ">>"].contains(&two.as_str()) {
                out.push(two);
                i += 2;
            } else {
                out.push(c.to_string());
                i += 1;
            }
        }
    }
    out
}

struct Parser<'a> {
    tokens: Vec<String>,
    pos: usize,
    atoms: &'a mut Vec<String>,
}

impl Parser<'_> {
    fn peek(&self) -> Option<&str> {
        self.tokens.get(self.pos).map(String::as_str)
    }
    fn atom(&mut self, text: String) -> Expr {
        let index = self.atoms.iter().position(|a| *a == text).unwrap_or_else(|| {
            self.atoms.push(text);
            self.atoms.len() - 1
        });
        Expr::Atom(index)
    }
    fn or(&mut self) -> Option<Expr> {
        let mut left = self.and()?;
        while self.peek() == Some("||") {
            self.pos += 1;
            left = Expr::Or(Box::new(left), Box::new(self.and()?));
        }
        Some(left)
    }
    fn and(&mut self) -> Option<Expr> {
        let mut left = self.unary()?;
        while self.peek() == Some("&&") {
            self.pos += 1;
            left = Expr::And(Box::new(left), Box::new(self.unary()?));
        }
        Some(left)
    }
    fn unary(&mut self) -> Option<Expr> {
        match self.peek()? {
            "!" => {
                self.pos += 1;
                Some(Expr::Not(Box::new(self.unary()?)))
            }
            "defined" => {
                self.pos += 1;
                let parenthesized = self.peek() == Some("(");
                self.pos += usize::from(parenthesized);
                let name = self.peek()?.to_owned();
                self.pos += 1;
                if parenthesized {
                    (self.peek() == Some(")")).then_some(())?;
                    self.pos += 1;
                }
                Some(self.atom(format!("defined({name})")))
            }
            "(" if self.parenthesized_formula() => {
                self.pos += 1;
                let inner = self.or()?;
                (self.peek() == Some(")")).then_some(())?;
                self.pos += 1;
                Some(inner)
            }
            _ => self.operand(),
        }
    }
    /// Whether the `(` at the cursor closes before anything but `&&`/`||`/`)` or the end follows.
    fn parenthesized_formula(&self) -> bool {
        let mut depth = 0;
        for (offset, t) in self.tokens[self.pos..].iter().enumerate() {
            match t.as_str() {
                "(" => depth += 1,
                ")" => {
                    depth -= 1;
                    if depth == 0 {
                        return matches!(self.tokens.get(self.pos + offset + 1).map(String::as_str), None | Some("&&" | "||" | ")"));
                    }
                }
                _ => {}
            }
        }
        false
    }
    /// A run of tokens up to a top-level `&&`/`||` or an unmatched `)`: a constant or an atom.
    fn operand(&mut self) -> Option<Expr> {
        let start = self.pos;
        let mut depth = 0usize;
        while let Some(t) = self.peek() {
            match t {
                "&&" | "||" if depth == 0 => break,
                ")" if depth == 0 => break,
                "(" => depth += 1,
                ")" => depth -= 1,
                _ => {}
            }
            self.pos += 1;
        }
        let run = &self.tokens[start..self.pos];
        match run {
            [] => None,
            [t] if t.chars().all(|c| c.is_ascii_digit()) => Some(Expr::Const(t.trim_start_matches('0') != "")),
            _ => {
                let text = run.join(" ");
                Some(self.atom(text))
            }
        }
    }
}

/// The conjunction of a condition chain: each condition holds as `taken` says.
fn chain(key: &BranchKey, atoms: &mut Vec<String>) -> Option<Expr> {
    let mut out = Expr::Const(true);
    for (condition, taken) in key {
        let mut parser = Parser { tokens: tokens(condition), pos: 0, atoms };
        let expr = parser.or()?;
        if parser.pos != parser.tokens.len() {
            return None;
        }
        let expr = if *taken { expr } else { Expr::Not(Box::new(expr)) };
        out = Expr::And(Box::new(out), Box::new(expr));
    }
    Some(out)
}

fn decide(premises: &[BranchKey], conclusion: &BranchKey) -> bool {
    let mut atoms = Vec::new();
    let mut premise = Expr::Const(true);
    for key in premises {
        let Some(expr) = chain(key, &mut atoms) else { return false };
        premise = Expr::And(Box::new(premise), Box::new(expr));
    }
    let Some(conclusion) = chain(conclusion, &mut atoms) else { return false };
    if atoms.len() > MAX_ATOMS {
        return false;
    }
    (0..1u32 << atoms.len()).all(|values| !premise.eval(values) || conclusion.eval(values))
}

thread_local! {
    static CACHE: RefCell<HashMap<(Vec<BranchKey>, BranchKey), bool>> = RefCell::new(HashMap::new());
}

/// Whether the conditions of every branch around a call (`premises`) imply the condition chain of
/// the definition's branch (`conclusion`).
pub(crate) fn implies(premises: &[BranchKey], conclusion: &BranchKey) -> bool {
    let key = (premises.to_vec(), conclusion.clone());
    if let Some(found) = CACHE.with(|c| c.borrow().get(&key).copied()) {
        return found;
    }
    let found = decide(premises, conclusion);
    CACHE.with(|c| {
        let mut cache = c.borrow_mut();
        if cache.len() > 10_000 {
            cache.clear();
        }
        cache.insert(key, found);
    });
    found
}
