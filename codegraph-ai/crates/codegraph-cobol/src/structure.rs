// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
// programs, sections,
// paragraphs, out-of-line PERFORMs, CALLs, ENTRYs and COPYs from the reference-format
// tokens, following the sentence structure the compiler uses.

use crate::reference_format::{Kind, Token};
use crate::reserved::is_reserved;
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone)]
pub struct Program {
    pub name: String,
    pub line_start: usize,
    pub line_end: usize,
    /// Containing program of a nested program.
    pub parent: Option<usize>,
    pub entries: Vec<String>,
    /// `PROGRAM-ID. n IS COMMON`: the programs its container contains may call it.
    pub common: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcKind {
    Section,
    Paragraph,
}

#[derive(Debug, Clone)]
pub struct Procedure {
    pub name: String,
    pub kind: ProcKind,
    pub line_start: usize,
    pub line_end: usize,
    pub program: Option<usize>,
    pub section: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Caller {
    Procedure(usize),
    Program(usize),
    File,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SiteKind {
    /// Out-of-line `PERFORM p [THRU q]`.
    Perform,
    /// `CALL 'literal'`.
    Call,
    /// `CALL identifier`.
    DynamicCall,
}

#[derive(Debug, Clone)]
pub struct Site {
    pub kind: SiteKind,
    pub caller: Caller,
    /// Procedure name, program literal or identifier (upper case for PERFORM/dynamic CALL).
    pub target: String,
    /// `OF|IN section` qualification of a PERFORM target.
    pub qualifier: Option<String>,
    pub thru: Option<String>,
    pub line: usize,
    pub start_byte: usize,
    pub end_byte: usize,
}

#[derive(Debug, Clone)]
pub struct Copy {
    pub name: String,
    pub library: Option<String>,
    pub line: usize,
}

#[derive(Debug, Default)]
pub struct Model {
    pub programs: Vec<Program>,
    pub procedures: Vec<Procedure>,
    pub sites: Vec<Site>,
    pub copies: Vec<Copy>,
}

fn is_word(token: &Token, upper: &str) -> bool {
    token.kind == Kind::Word && token.upper == upper
}

/// A user-defined word that can name a procedure (all-digit names included).
fn is_procedure_name(token: &Token) -> bool {
    token.kind == Kind::Word && !is_reserved(&token.upper) && token.upper.chars().any(|c| c.is_ascii_alphanumeric())
}

/// the program names an identifier of a `CALL` stands for: a level 78 constant, or a level 01/77
/// item with a `VALUE` whose name is written nowhere else than in its declaration and as the target of a `CALL`.
fn constants(tokens: &[Token]) -> HashMap<String, String> {
    let mut declared: HashMap<String, Vec<(bool, Option<String>)>> = HashMap::new();
    for i in 1..tokens.len() {
        let level = tokens[i - 1].upper.as_str();
        let starts = i < 2 || tokens[i - 2].kind == Kind::Period;
        if !starts || !matches!(level, "78" | "01" | "1" | "77") || tokens[i].kind != Kind::Word {
            continue;
        }
        let entry = &tokens[i + 1..];
        let entry = &entry[..entry.iter().position(|t| t.kind == Kind::Period).unwrap_or(entry.len())];
        let value = entry.iter().position(|t| is_word(t, "VALUE")).and_then(|v| entry.get(v + 1..)).and_then(|rest| rest.iter().find(|t| !is_word(t, "IS")))
            .filter(|t| t.kind == Kind::Literal).map(|t| t.text.trim().to_owned());
        declared.entry(tokens[i].upper.clone()).or_default().push((level == "78", value.filter(|_| !entry.iter().any(|t| is_word(t, "REDEFINES")))));
    }
    declared.into_iter().filter_map(|(name, list)| {
        let [(constant, Some(value))] = &list[..] else { return None };
        let written = tokens.iter().filter(|t| is_word(t, &name)).count();
        let called = tokens.windows(2).filter(|w| is_word(&w[0], "CALL") && is_word(&w[1], &name)).count();
        (*constant || written == called + 1).then(|| (name, value.clone()))
    }).collect()
}

struct Builder<'a> {
    tokens: &'a [Token],
    constants: HashMap<String, String>,
    model: Model,
    /// Open programs, innermost last.
    stack: Vec<usize>,
    /// Programs closed by a later END PROGRAM (nested ones stay open meanwhile).
    ended_later: HashSet<String>,
    in_procedure: bool,
    sentence_start: bool,
    section: Option<usize>,
    paragraph: Option<usize>,
    /// Line of the last token consumed (content line for range ends).
    last_line: usize,
}

pub fn analyze(tokens: &[Token]) -> Model {
    let ended_later = tokens
        .windows(3)
        .filter(|w| is_word(&w[0], "END") && is_word(&w[1], "PROGRAM"))
        .map(|w| w[2].upper.clone())
        .collect();
    let has_program = tokens.iter().any(|t| is_word(t, "PROGRAM-ID"));
    let mut builder = Builder {
        tokens,
        constants: constants(tokens),
        model: Model::default(),
        stack: Vec::new(),
        ended_later,
        // A copybook (no program) is analyzed as procedure text throughout.
        in_procedure: !has_program,
        sentence_start: true,
        section: None,
        paragraph: None,
        last_line: 0,
    };
    builder.run();
    builder.model
}

impl Builder<'_> {
    fn run(&mut self) {
        let mut i = 0;
        while i < self.tokens.len() {
            i = self.step(i);
        }
        let end = self.last_line;
        self.close_procedures(end);
        while let Some(program) = self.stack.pop() {
            self.model.programs[program].line_end = end;
        }
    }

    fn token(&self, i: usize) -> Option<&Token> {
        self.tokens.get(i)
    }

    fn consume(&mut self, i: usize) -> usize {
        if let Some(t) = self.tokens.get(i) {
            self.last_line = t.line;
        }
        i + 1
    }

    /// Index after the next separator period from `i` (or the end).
    fn skip_to_period(&mut self, mut i: usize) -> usize {
        while let Some(t) = self.token(i) {
            let period = t.kind == Kind::Period;
            i = self.consume(i);
            if period {
                break;
            }
        }
        i
    }

    fn caller(&self) -> Caller {
        match (self.paragraph, self.section, self.stack.last()) {
            (Some(p), _, _) | (None, Some(p), _) => Caller::Procedure(p),
            (None, None, Some(program)) => Caller::Program(*program),
            _ => Caller::File,
        }
    }

    fn close_procedures(&mut self, end: usize) {
        if let Some(p) = self.paragraph.take() {
            self.model.procedures[p].line_end = end;
        }
        if let Some(s) = self.section.take() {
            self.model.procedures[s].line_end = end;
        }
    }

    fn step(&mut self, i: usize) -> usize {
        let tokens = self.tokens;
        let t = &tokens[i];
        let next = tokens.get(i + 1);
        // EXEC … END-EXEC: opaque, except `EXEC SQL INCLUDE m` which includes a member
        // like COPY (DB2 precompiler).
        if is_word(t, "EXEC") {
            let include = next.is_some_and(|n| is_word(n, "SQL")) && tokens.get(i + 2).is_some_and(|n| is_word(n, "INCLUDE"));
            let member = tokens.get(i + 3).filter(|n| include && matches!(n.kind, Kind::Word | Kind::Literal));
            let mut j = self.consume(i);
            while let Some(u) = self.token(j) {
                let end = is_word(u, "END-EXEC");
                j = self.consume(j);
                if end {
                    break;
                }
            }
            if let Some(member) = member {
                self.model.copies.push(Copy { name: member.text.clone(), library: None, line: member.line });
                self.sentence_start = self.in_procedure || self.sentence_start;
            } else {
                self.sentence_start = false;
            }
            return j;
        }
        // COPY name [OF|IN library] … .  (compiler-directing: sentence state unchanged)
        if is_word(t, "COPY") {
            if let Some(name) = next.filter(|n| matches!(n.kind, Kind::Word | Kind::Literal)) {
                let library = match (self.token(i + 2), self.token(i + 3)) {
                    (Some(of), Some(lib)) if (is_word(of, "OF") || is_word(of, "IN")) && matches!(lib.kind, Kind::Word | Kind::Literal) => Some(lib.text.clone()),
                    _ => None,
                };
                self.model.copies.push(Copy { name: name.text.clone(), library, line: t.line });
            }
            // Copied text in the procedure division is made of whole sentences.
            let start = self.sentence_start;
            let j = self.skip_to_period(i);
            self.sentence_start = self.in_procedure || start;
            return j;
        }
        // Program boundaries.
        if (is_word(t, "IDENTIFICATION") || is_word(t, "ID")) && next.is_some_and(|n| is_word(n, "DIVISION")) {
            self.begin_program(t.line);
            return self.skip_to_period(i);
        }
        if is_word(t, "PROGRAM-ID") {
            if self.stack.last().is_none_or(|p| !self.model.programs[*p].name.is_empty()) {
                self.begin_program(t.line);
            }
            let mut j = self.consume(i);
            if self.token(j).is_some_and(|n| n.kind == Kind::Period) {
                j = self.consume(j);
            }
            if let Some(name) = self.token(j).filter(|n| matches!(n.kind, Kind::Word | Kind::Literal)) {
                let program = *self.stack.last().unwrap();
                self.model.programs[program].name = name.text.clone();
                let clauses = self.tokens[j..].iter().take_while(|t| t.kind != Kind::Period);
                self.model.programs[program].common = clauses.skip(1).any(|t| is_word(t, "COMMON"));
            }
            return self.skip_to_period(j);
        }
        if is_word(t, "END") && next.is_some_and(|n| is_word(n, "PROGRAM")) {
            let name = self.token(i + 2).map(|n| n.upper.clone()).unwrap_or_default();
            let before = self.last_line;
            self.close_procedures(before);
            let j = self.skip_to_period(i);
            let end = self.last_line;
            while let Some(program) = self.stack.pop() {
                self.model.programs[program].line_end = end;
                if self.model.programs[program].name.to_uppercase() == name {
                    break;
                }
            }
            self.in_procedure = false;
            self.sentence_start = true;
            return j;
        }
        if is_word(t, "PROCEDURE") && next.is_some_and(|n| is_word(n, "DIVISION")) {
            let j = self.skip_to_period(i);
            self.in_procedure = true;
            self.sentence_start = true;
            return j;
        }
        if !self.in_procedure {
            let j = self.consume(i);
            self.sentence_start = t.kind == Kind::Period;
            return j;
        }
        // Procedure headers at the start of a sentence.
        if self.sentence_start && is_procedure_name(t) {
            let section = next.is_some_and(|n| is_word(n, "SECTION"));
            if section || next.is_some_and(|n| n.kind == Kind::Period) {
                let end = self.last_line;
                let program = self.stack.last().copied();
                let index = self.model.procedures.len();
                if section {
                    self.close_procedures(end);
                    self.model.procedures.push(Procedure { name: t.text.clone(), kind: ProcKind::Section, line_start: t.line, line_end: t.line, program, section: None });
                    self.section = Some(index);
                } else {
                    if let Some(p) = self.paragraph.take() {
                        self.model.procedures[p].line_end = end;
                    }
                    self.model.procedures.push(Procedure { name: t.text.clone(), kind: ProcKind::Paragraph, line_start: t.line, line_end: t.line, program, section: self.section });
                    self.paragraph = Some(index);
                }
                let j = self.skip_to_period(i);
                self.sentence_start = true;
                return j;
            }
        }
        self.sentence_start = t.kind == Kind::Period;
        if is_word(t, "PERFORM") {
            return self.perform(i);
        }
        if is_word(t, "CALL") {
            if let Some(target) = next {
                let kind = match target.kind {
                    Kind::Literal => Some(SiteKind::Call),
                    Kind::Word if self.constants.contains_key(&target.upper) => Some(SiteKind::Call),
                    Kind::Word if !is_reserved(&target.upper) => Some(SiteKind::DynamicCall),
                    _ => None,
                };
                if let Some(kind) = kind {
                    let name = match self.constants.get(&target.upper) {
                        Some(value) if target.kind == Kind::Word => value.clone(),
                        _ if kind == SiteKind::Call => target.text.trim().to_owned(),
                        _ => target.upper.clone(),
                    };
                    self.model.sites.push(Site { kind, caller: self.caller(), target: name, qualifier: None, thru: None, line: target.line,
                                                 start_byte: t.start_byte, end_byte: target.end_byte });
                }
            }
            return self.consume(i);
        }
        if is_word(t, "ENTRY") {
            if let (Some(literal), Some(program)) = (next.filter(|n| n.kind == Kind::Literal), self.stack.last()) {
                self.model.programs[*program].entries.push(literal.text.trim().to_owned());
            }
            return self.consume(i);
        }
        self.consume(i)
    }

    fn begin_program(&mut self, line: usize) {
        // A program not closed by a later END PROGRAM ends where the next one begins.
        if let Some(open) = self.stack.last().copied() {
            let name = self.model.programs[open].name.to_uppercase();
            if !self.ended_later.contains(&name) {
                let end = self.last_line;
                self.close_procedures(end);
                self.stack.pop();
                self.model.programs[open].line_end = end;
            } else {
                let end = self.last_line;
                self.close_procedures(end);
            }
        }
        let parent = self.stack.last().copied();
        self.model.programs.push(Program { name: String::new(), line_start: line, line_end: line, parent, entries: Vec::new(), common: false });
        self.stack.push(self.model.programs.len() - 1);
        self.in_procedure = false;
        self.sentence_start = true;
    }

    /// `PERFORM p [OF|IN s] [THRU|THROUGH q [OF|IN s]] …`: out-of-line when the first
    /// operand is a procedure name not followed by TIMES (inline forms start with a
    /// keyword, a statement or `n TIMES`).
    fn perform(&mut self, i: usize) -> usize {
        let tokens = self.tokens;
        let start = &tokens[i];
        let j = self.consume(i);
        let Some(target) = tokens.get(j).filter(|t| is_procedure_name(t)) else { return j };
        if tokens.get(j + 1).is_some_and(|t| is_word(t, "TIMES")) {
            return j;
        }
        // a procedure name is never followed by `(`: `X(I) TIMES` is an inline count
        if tokens.get(j + 1).is_some_and(|t| t.kind == Kind::Other && t.text == "(") {
            return j;
        }
        let mut k = j + 1;
        let mut qualifier = None;
        if tokens.get(k).is_some_and(|t| is_word(t, "OF") || is_word(t, "IN")) {
            qualifier = tokens.get(k + 1).filter(|t| is_procedure_name(t)).map(|t| t.upper.clone());
            k += 2;
        }
        let mut thru = None;
        if tokens.get(k).is_some_and(|t| is_word(t, "THRU") || is_word(t, "THROUGH")) {
            thru = tokens.get(k + 1).filter(|t| is_procedure_name(t)).map(|t| t.text.clone());
        }
        let site = Site { kind: SiteKind::Perform, caller: self.caller(), target: target.upper.clone(), qualifier, thru,
                          line: target.line, start_byte: start.start_byte, end_byte: target.end_byte };
        self.model.sites.push(site);
        self.consume(j)
    }
}
