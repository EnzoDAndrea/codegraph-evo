// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! a recursive-descent
//! parser over the preprocessed tokens of one projection. It follows the IEEE 1800-2017
//! grammar for what the graph uses: design units, functions and tasks, module instances,
//! statements and expressions down to the call sites. An unknown construct is a syntax
//! error; the item it is in is dropped, the parser resumes after it and
//! the projection's facts are partial (`Parsed::errors`), never the whole file rejected.

use crate::pp::{Kind, Tok};
use codegraph_parser_api::{ComplexityBuilder, ComplexityMetrics};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unit {
    /// module, macromodule, interface, program, package, primitive, class
    pub kind: String,
    pub name: String,
    pub line: usize,
    pub col: usize,
    pub start_line: usize,
    pub end_line: usize,
    /// the unit the declaration is nested in (a class in a package or a module).
    pub parent: Option<usize>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Func {
    /// Enclosing unit (None: the compilation unit `$unit`).
    pub unit: Option<usize>,
    /// function or task
    pub kind: String,
    pub name: String,
    pub line: usize,
    pub col: usize,
    pub start_line: usize,
    pub end_line: usize,
    pub ports: usize,
    /// Branches (`if`, `case` and its items), loops and nesting of the body.
    pub complexity: ComplexityMetrics,
    /// a method read as a class item of a fragment file (no class around it in the
    /// file): its calls are in a class (`class_method`) and it is never a target.
    pub class_item: bool,
    /// declared `virtual` (or `pure virtual`) in a class body (IEEE 1800-2017 §8.20).
    pub is_virtual: bool,
    /// declared `static` in a class body (§8.10)
    pub is_static: bool,
    /// the generate block (index into `regions`) it is declared in: a scope of its own (§27.6)
    pub region: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Instance {
    /// None for an instance of a fragment file (module items without a unit around them,
    /// read in the context of the unit that includes the file).
    pub unit: Option<usize>,
    /// Module type (`` `NAME `` for an opaque macro).
    pub module: String,
    pub opaque: bool,
    pub name: String,
    pub line: usize,
    pub col: usize,
    /// Named parameter overrides (`#(.P(…))`) and their count with the positional ones.
    pub params: Vec<String>,
    pub param_count: usize,
    /// Named port connections and the count of all connections.
    pub ports: Vec<String>,
    pub port_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Call {
    pub unit: Option<usize>,
    /// Enclosing function or task.
    pub func: Option<usize>,
    pub name: String,
    /// `a.b.f(…)` (member or hierarchical) or `p::f(…)`.
    pub qualified: bool,
    /// The scope of `p::f(…)`.
    pub scope: Option<String>,
    pub line: usize,
    pub col: usize,
    pub args: usize,
    /// in a class item of a fragment file.
    pub class_item: bool,
    /// `x` of a member call `x.f(…)` written with one name (`this` and `super` included).
    pub receiver: Option<String>,
}

/// `import p::name;`, `import p::*;` (name None), or a DPI import `import "DPI-C" … f(…);`
/// (package None): the names a scope sees.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Import {
    pub unit: Option<usize>,
    /// an import declared in a statement block (`begin import p::*; … end`): the block's
    /// names, never the unit's; the function (None: a block outside functions) it is in.
    pub block: bool,
    pub func: Option<usize>,
    pub package: Option<String>,
    pub name: Option<String>,
    /// a block import's `import` keyword (line, column) and the token closing its block
    /// (`end`, `join*`, `endfunction`, `endtask`); None outside blocks.
    pub at: Option<(usize, usize)>,
    pub end: Option<(usize, usize)>,
}

/// `typedef … name;` (not a forward `typedef class C;`): a type alias of its scope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Typedef {
    /// The generate block it is declared in
    pub region: Option<usize>,
    pub unit: Option<usize>,
    /// Enclosing function or task (a block declaration).
    pub func: Option<usize>,
    pub name: String,
    pub line: usize,
    pub col: usize,
    pub start_line: usize,
    pub end_line: usize,
}

/// a method declared without a body in a class (`extern function int get(int k);`,
/// `extern task`, `pure virtual function`): never a resolution target, its definition is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prototype {
    /// None for a prototype of a class-body fragment file.
    pub unit: Option<usize>,
    /// function or task
    pub kind: String,
    pub name: String,
    /// `pure virtual` (no definition anywhere), else `extern` (defined out of the class).
    pub pure: bool,
    /// `virtual` or `pure virtual`.
    pub is_virtual: bool,
    pub is_static: bool,
    pub line: usize,
    pub col: usize,
    pub start_line: usize,
    pub end_line: usize,
}

/// a clause of a class header (`extends B`, `implements I, J`; an interface
/// class `extends I, J`). `p::B` keeps its scope; a type parameter of the class is no clause.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Supertype {
    pub unit: usize,
    /// extends, implements
    pub relation: String,
    pub name: String,
    pub scope: Option<String>,
    pub line: usize,
    pub col: usize,
}

/// a use of a type name (`T x;`, `p::T`, `T'(…)`, a return or port
/// type) in SystemVerilog, a reference site of its scope (the resolver links it to a typedef).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeRef {
    pub unit: Option<usize>,
    pub func: Option<usize>,
    pub name: String,
    /// The package of `p::T`.
    pub scope: Option<String>,
    pub line: usize,
    pub col: usize,
    /// the variables or the port declared with the type.
    pub declares: Vec<String>,
}

/// a macro of unknown text that may declare members of a class: an item of a class body
/// (or of a file at `$unit`, for class-body fragments), or in a class header (`header`, also a base that is a type
/// parameter): the class's members or bases are not all visible.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassMacro {
    pub unit: Option<usize>,
    pub header: bool,
    pub line: usize,
}

#[derive(Debug, Default, Clone)]
pub struct Parsed {
    /// The generate blocks: line and column of `begin` and of `end`.
    pub regions: Vec<((usize, usize), (usize, usize))>,
    pub class_macros: Vec<ClassMacro>,
    pub imports: Vec<Import>,
    pub units: Vec<Unit>,
    pub funcs: Vec<Func>,
    /// declarations outside `funcs`, so outside every lookup of the resolver.
    pub typedefs: Vec<Typedef>,
    pub prototypes: Vec<Prototype>,
    pub instances: Vec<Instance>,
    pub calls: Vec<Call>,
    /// Token index → enclosing unit, for includes.
    pub unit_spans: Vec<(usize, usize, usize)>,
    pub supertypes: Vec<Supertype>,
    pub type_refs: Vec<TypeRef>,
    /// the names declared somewhere in the file with a built-in type (they may hide an object).
    pub plain_names: std::collections::HashSet<String>,
    /// residual syntax errors; the items they are in are not in the facts.
    pub errors: Vec<SyntaxError>,
}

#[derive(Debug, Clone)]
pub struct SyntaxError {
    pub line: usize,
    pub col: usize,
    pub message: String,
}

/// Keywords of IEEE 1800-2017 (Annex B) that can never be a call or a module type.
const KEYWORDS: &[&str] = &[
    "accept_on", "alias", "always", "always_comb", "always_ff", "always_latch", "and", "assert", "assign", "assume", "automatic", "before",
    "begin", "bind", "bins", "binsof", "bit", "break", "buf", "bufif0", "bufif1", "byte", "case", "casex", "casez", "cell", "chandle",
    "checker", "class", "clocking", "cmos", "config", "const", "constraint", "context", "continue", "cover", "covergroup", "coverpoint",
    "cross", "deassign", "default", "defparam", "design", "disable", "dist", "do", "edge", "else", "end", "endcase", "endchecker",
    "endclass", "endclocking", "endconfig", "endfunction", "endgenerate", "endgroup", "endinterface", "endmodule", "endpackage",
    "endprimitive", "endprogram", "endproperty", "endspecify", "endsequence", "endtable", "endtask", "enum", "event", "eventually",
    "expect", "export", "extends", "extern", "final", "first_match", "for", "force", "foreach", "forever", "fork", "forkjoin", "function",
    "generate", "genvar", "global", "highz0", "highz1", "if", "iff", "ifnone", "ignore_bins", "illegal_bins", "implements", "implies",
    "import", "incdir", "include", "initial", "inout", "input", "inside", "instance", "int", "integer", "interconnect", "interface",
    "intersect", "join", "join_any", "join_none", "large", "let", "liblist", "library", "local", "localparam", "logic", "longint",
    "macromodule", "matches", "medium", "modport", "module", "nand", "negedge", "nettype", "new", "nexttime", "nmos", "nor",
    "noshowcancelled", "not", "notif0", "notif1", "null", "or", "output", "package", "packed", "parameter", "pmos", "posedge", "primitive",
    "priority", "program", "property", "protected", "pull0", "pull1", "pulldown", "pullup", "pulsestyle_ondetect", "pulsestyle_onevent",
    "pure", "rand", "randc", "randcase", "randsequence", "rcmos", "real", "realtime", "ref", "reg", "reject_on", "release", "repeat",
    "restrict", "return", "rnmos", "rpmos", "rtran", "rtranif0", "rtranif1", "s_always", "s_eventually", "s_nexttime", "s_until",
    "s_until_with", "scalared", "sequence", "shortint", "shortreal", "showcancelled", "signed", "small", "soft", "solve", "specify",
    "specparam", "static", "string", "strong", "strong0", "strong1", "struct", "super", "supply0", "supply1", "sync_accept_on",
    "sync_reject_on", "table", "tagged", "task", "this", "throughout", "time", "timeprecision", "timeunit", "tran", "tranif0", "tranif1",
    "tri", "tri0", "tri1", "triand", "trior", "trireg", "type", "typedef", "union", "unique", "unique0", "unsigned", "until", "until_with",
    "untyped", "use", "uwire", "var", "vectored", "virtual", "void", "wait", "wait_order", "wand", "weak", "weak0", "weak1", "while",
    "wildcard", "wire", "with", "within", "wor", "xnor", "xor",
];

/// Keywords of IEEE 1364-2005 (Annex B), for `.v` files, with the immediate formal
/// statements Yosys reads in them (`read_verilog -formal`).
const KEYWORDS_2005: &[&str] = &[
    "always", "and", "assign", "automatic", "begin", "buf", "bufif0", "bufif1", "case", "casex", "casez", "cell", "cmos", "config", "deassign",
    "default", "defparam", "design", "disable", "edge", "else", "end", "endcase", "endconfig", "endfunction", "endgenerate", "endmodule",
    "endprimitive", "endspecify", "endtable", "endtask", "event", "for", "force", "forever", "fork", "function", "generate", "genvar",
    "highz0", "highz1", "if", "ifnone", "incdir", "include", "initial", "inout", "input", "instance", "integer", "join", "large", "liblist",
    "library", "localparam", "macromodule", "medium", "module", "nand", "negedge", "nmos", "nor", "noshowcancelled", "not", "notif0",
    "notif1", "or", "output", "parameter", "pmos", "posedge", "primitive", "pull0", "pull1", "pulldown", "pullup", "pulsestyle_onevent",
    "pulsestyle_ondetect", "rcmos", "real", "realtime", "reg", "release", "repeat", "rnmos", "rpmos", "rtran", "rtranif0", "rtranif1",
    "scalared", "showcancelled", "signed", "small", "specify", "specparam", "strong0", "strong1", "supply0", "supply1", "table", "task",
    "time", "tran", "tranif0", "tranif1", "tri", "tri0", "tri1", "triand", "trior", "trireg", "unsigned", "use", "uwire", "vectored", "wait",
    "wand", "weak0", "weak1", "while", "wire", "wor", "xnor", "xor", "assert", "assume", "cover", "restrict",
];

/// the words IEEE 1364-2001 reserves for configurations and library maps (§13). The parser skips a `config`
/// block whole, so in a Verilog file they are names elsewhere, as in IEEE 1364-1995 (netlists name modules `cell`).
const CONFIG_WORDS: &[&str] = &["cell", "config", "design", "endconfig", "incdir", "include", "instance", "liblist", "library", "use"];

/// Built-in gate and switch primitives: their instances are not module instances.
const GATES: &[&str] = &[
    "and", "nand", "or", "nor", "xor", "xnor", "buf", "not", "bufif0", "bufif1", "notif0", "notif1", "pullup", "pulldown", "cmos", "rcmos",
    "nmos", "pmos", "rnmos", "rpmos", "tran", "rtran", "tranif0", "tranif1", "rtranif0", "rtranif1",
];

/// Keywords that start a data or net declaration.
const DECL_STARTS: &[&str] = &[
    "input", "output", "inout", "ref", "wire", "reg", "logic", "bit", "byte", "shortint", "int", "longint", "integer", "time", "real", "realtime",
    "shortreal", "string", "chandle", "event", "tri", "tri0", "tri1", "triand", "trior", "trireg", "wand", "wor", "uwire", "supply0", "supply1",
    "genvar", "parameter", "localparam", "specparam", "defparam", "var", "const", "static", "automatic", "signed", "unsigned", "enum", "struct",
    "union", "typedef", "interconnect", "nettype", "rand", "randc", "void",
    // `virtual [interface] name[.modport] v;`
    "virtual",
];

/// keywords after which `T name` declares `name` of type `T`.
const TYPE_PREFIXES: &[&str] = &[
    "input", "output", "inout", "ref", "var", "const", "static", "automatic", "rand", "randc", "local", "protected", "localparam", "parameter",
    "typedef",
];

/// keywords that open a block and the keyword closing it (error recovery).
const BLOCKS: &[(&str, &str)] = &[
    ("begin", "end"), ("fork", "join"), ("case", "endcase"), ("casex", "endcase"), ("casez", "endcase"), ("randcase", "endcase"),
    ("function", "endfunction"), ("task", "endtask"), ("class", "endclass"), ("module", "endmodule"), ("macromodule", "endmodule"),
    ("interface", "endinterface"), ("program", "endprogram"), ("package", "endpackage"), ("generate", "endgenerate"),
    ("covergroup", "endgroup"), ("property", "endproperty"), ("sequence", "endsequence"), ("randsequence", "endsequence"),
    ("clocking", "endclocking"), ("specify", "endspecify"), ("primitive", "endprimitive"), ("config", "endconfig"),
    ("checker", "endchecker"), ("table", "endtable"),
];

/// Keywords closing a design unit or a class.
const UNIT_ENDS: &[&str] = &["endmodule", "endinterface", "endprogram", "endpackage", "endclass", "endprimitive"];

/// The name an identifier token denotes: an escaped identifier (`\cpu3 `) without its
/// backslash (IEEE 1800-2017 §5.6.1: `\cpu3` and `cpu3` are the same name).
fn name_of(t: &Tok) -> String {
    t.text.strip_prefix('\\').unwrap_or(&t.text).to_owned()
}

/// `sv`: the file is SystemVerilog (`.sv`, `.svh`), else Verilog (`.v`, `.vh`).
pub fn parse(tokens: &[Tok], sv: bool) -> Result<Parsed, SyntaxError> {
    const BUILT_IN: &[&str] = &["logic", "bit", "byte", "shortint", "int", "longint", "integer", "time", "real", "realtime", "string", "event", "reg", "wire", "signed", "unsigned", "chandle"];
    let plain_names = tokens.windows(3)
        .filter(|w| (BUILT_IN.contains(&w[0].text.as_str()) || w[0].text == "]") && w[1].kind == Kind::Ident && matches!(w[2].text.as_str(), ";" | "," | "=" | ")" | "["))
        .map(|w| name_of(&w[1])).collect();
    let mut p = P { t: tokens, i: 0, out: Parsed { plain_names, ..Parsed::default() }, unit: None, func: None, sv, complexity: None, type_params: Vec::new(), class_fragment: false, method_virtual: false, method_static: false, blocks: Vec::new(), generated: Vec::new() };
    p.source_text();
    Ok(p.out)
}

struct P<'a> {
    sv: bool,
    /// The complexity of the function or task being parsed.
    complexity: Option<ComplexityBuilder>,
    t: &'a [Tok],
    i: usize,
    out: Parsed,
    unit: Option<usize>,
    func: Option<usize>,
    /// `type T` parameters of each unit (never typedef references).
    type_params: Vec<(usize, String)>,
    /// reading a class item of a fragment file.
    class_fragment: bool,
    /// the method about to be read has the `virtual` qualifier.
    method_virtual: bool,
    method_static: bool,
    /// the block imports (indices into `out.imports`) of each open statement block or
    /// function/task body, innermost last.
    blocks: Vec<Vec<usize>>,
    /// The open generate blocks (indices into `out.regions`), innermost last.
    generated: Vec<usize>,
}

/// Lengths of the facts, to drop those of an item with a syntax error.
struct Snapshot([usize; 11]);

type R<T> = Result<T, SyntaxError>;

impl P<'_> {
    fn is_keyword(&self, s: &str) -> bool {
        if self.sv {
            KEYWORDS.contains(&s)
        } else {
            KEYWORDS_2005.contains(&s) && !CONFIG_WORDS.contains(&s)
        }
    }
    fn cx(&mut self, f: impl FnOnce(&mut ComplexityBuilder)) {
        if let Some(c) = self.complexity.as_mut() {
            f(c);
        }
    }
    fn tok(&self, k: usize) -> Option<&Tok> {
        self.t.get(k)
    }
    fn cur(&self) -> Option<&Tok> {
        self.t.get(self.i)
    }
    fn text(&self, k: usize) -> &str {
        self.t.get(k).map(|t| t.text.as_str()).unwrap_or("")
    }
    fn at(&self, s: &str) -> bool {
        self.cur().is_some_and(|t| t.text == s && t.kind != Kind::Str)
    }
    fn at_kw(&self, s: &str) -> bool {
        self.cur().is_some_and(|t| t.kind == Kind::Ident && t.text == s)
    }
    fn eat(&mut self, s: &str) -> bool {
        if self.at(s) {
            self.i += 1;
            true
        } else {
            false
        }
    }
    fn err<T>(&self, message: impl Into<String>) -> R<T> {
        let (line, col) = self.cur().or_else(|| self.t.last()).map(|t| (t.line, t.col)).unwrap_or((0, 0));
        Err(SyntaxError { line, col, message: format!("{} (at {:?})", message.into(), self.cur().map(|t| t.text.as_str()).unwrap_or("<eof>")) })
    }
    fn expect(&mut self, s: &str) -> R<()> {
        if self.eat(s) {
            Ok(())
        } else {
            self.err(format!("expected `{s}`"))
        }
    }
    fn is_ident(&self, k: usize) -> bool {
        self.tok(k).is_some_and(|t| t.kind == Kind::Ident && !self.is_keyword(&t.text))
    }
    fn ident(&mut self) -> R<Tok> {
        if self.is_ident(self.i) {
            self.i += 1;
            Ok(self.t[self.i - 1].clone())
        } else {
            self.err("expected an identifier")
        }
    }
    fn line(&self) -> usize {
        self.cur().or_else(|| self.t.last()).map(|t| t.line).unwrap_or(0)
    }
    fn prev_line(&self) -> usize {
        self.t.get(self.i.saturating_sub(1)).map(|t| t.line).unwrap_or(0)
    }

    /// open a statement block (or a function/task body); its depth.
    fn open_block(&mut self) -> usize {
        self.blocks.push(Vec::new());
        self.blocks.len() - 1
    }

    /// the block opened at `depth` ends at the current token: its imports get the end.
    fn close_block(&mut self, depth: usize) {
        let end = self.cur().map(|t| (t.line, t.col));
        let frames = self.blocks.split_off(depth.min(self.blocks.len()));
        if let Some(frame) = frames.first() {
            for &i in frame {
                if let Some(import) = self.out.imports.get_mut(i) {
                    import.end = end;
                }
            }
        }
    }

    /// `: name` after an end keyword.
    fn end_label(&mut self) {
        if self.at(":") && self.tok(self.i + 1).is_some_and(|t| t.kind == Kind::Ident) {
            self.i += 2;
        }
    }

    // ---- source text -------------------------------------------------------------------

    fn source_text(&mut self) {
        if self.enum_list_fragment() {
            self.i = self.t.len();
            return;
        }
        while self.cur().is_some() {
            self.recover(None, Self::description);
        }
    }

    /// a file that is only a list of enum constants (`A, B = 2, C[3],`), the body of an
    /// `enum { … }` that includes it (§6.19): no item, no fact.
    fn enum_list_fragment(&self) -> bool {
        if self.t.is_empty() || self.t.iter().any(|t| t.kind == Kind::Op && t.text == ";") {
            return false;
        }
        let mut k = 0;
        loop {
            if !self.is_ident(k) {
                return false;
            }
            k += 1;
            if self.text(k) == "[" {
                match self.matching(k) {
                    Some(c) => k = c + 1,
                    None => return false,
                }
            }
            if self.text(k) == "=" {
                k += 1;
                while self.tok(k).is_some_and(|t| !(t.kind == Kind::Op && t.text == ",")) {
                    if self.text(k) == "(" || self.text(k) == "[" || self.text(k) == "{" {
                        match self.matching(k) {
                            Some(c) => k = c,
                            None => return false,
                        }
                    }
                    k += 1;
                }
            }
            match self.tok(k) {
                None => return true,
                Some(t) if t.kind == Kind::Op && t.text == "," => {
                    k += 1;
                    if self.tok(k).is_none() {
                        return true;
                    }
                }
                Some(_) => return false,
            }
        }
    }

    fn snapshot(&self) -> Snapshot {
        let o = &self.out;
        Snapshot([
            o.imports.len(),
            o.units.len(),
            o.funcs.len(),
            o.typedefs.len(),
            o.prototypes.len(),
            o.instances.len(),
            o.calls.len(),
            o.unit_spans.len(),
            o.supertypes.len(),
            o.type_refs.len(),
            o.class_macros.len(),
        ])
    }

    fn rollback(&mut self, s: &Snapshot) {
        let o = &mut self.out;
        let [a, b, c, d, e, f, g, h, i, j, k] = s.0;
        o.class_macros.truncate(k);
        o.imports.truncate(a);
        o.units.truncate(b);
        o.funcs.truncate(c);
        o.typedefs.truncate(d);
        o.prototypes.truncate(e);
        o.instances.truncate(f);
        o.calls.truncate(g);
        o.unit_spans.truncate(h);
        o.supertypes.truncate(i);
        o.type_refs.truncate(j);
        let units = o.units.len();
        self.type_params.retain(|(u, _)| *u < units);
    }

    /// parse one item of the scope `unit`; on a syntax error record it,
    /// drop the facts of the item and resume after the item (`skip_item`).
    fn recover(&mut self, unit: Option<usize>, item: impl FnOnce(&mut Self) -> R<()>) {
        let start = self.i;
        let snapshot = self.snapshot();
        let blocks = self.blocks.len();
        let generated = self.generated.len();
        if let Err(e) = item(self) {
            self.out.errors.push(e);
            self.rollback(&snapshot);
            // the blocks of the dropped item are dropped with its imports
            self.blocks.truncate(blocks);
            self.generated.truncate(generated);
            self.unit = unit;
            self.func = None;
            self.complexity = None;
            self.class_fragment = false;
            self.method_virtual = false;
            self.method_static = false;
            self.i = start;
            self.skip_item();
            if self.i == start {
                self.i += 1;
            }
        }
    }

    /// The closing keyword of the block a language keyword at `k` opens, if it opens one.
    fn opens(&self, k: usize, item_start: usize) -> Option<&'static str> {
        let t = self.tok(k)?;
        if t.kind != Kind::Ident || !self.is_keyword(&t.text) {
            return None;
        }
        let close = BLOCKS.iter().find(|(o, _)| *o == t.text)?.1;
        let prev = if k > 0 { self.text(k - 1) } else { "" };
        let opens = match t.text.as_str() {
            "fork" => !matches!(prev, "wait" | "disable"),
            // a prototype (`extern`, `pure virtual`, DPI `import`/`export`) has no body
            "function" | "task" => !(item_start..k).rev().take_while(|&j| self.text(j) != ";").any(|j| matches!(self.text(j), "extern" | "pure" | "import" | "export")),
            "class" => prev != "typedef" && !(prev == "interface" && k >= 2 && self.text(k - 2) == "typedef"),
            "module" | "macromodule" => prev != "extern",
            "interface" => self.text(k + 1) != "class" && prev != "virtual",
            "property" | "sequence" => !matches!(prev, "assert" | "assume" | "cover" | "restrict" | "expect"),
            // `default clocking cb;` declares no block
            "clocking" => !(self.text(k + 1) == ";" || self.text(k + 2) == ";"),
            _ => true,
        };
        opens.then_some(close)
    }

    /// move past the item starting at the cursor: up to its `;` at depth
    /// 0, or past the keyword closing the blocks it opens (and an `else` branch after it);
    /// stop before a closing keyword it did not open (its enclosing construct's).
    fn skip_item(&mut self) {
        let start = self.i;
        let mut depth = 0i32;
        let mut stack: Vec<&'static str> = Vec::new();
        let mut k = self.i;
        while let Some(t) = self.tok(k) {
            if t.kind == Kind::Op {
                match t.text.as_str() {
                    "(" | "[" | "{" => depth += 1,
                    ")" | "]" | "}" => depth = (depth - 1).max(0),
                    ";" if depth == 0 && stack.is_empty() => {
                        self.i = k + 1;
                        return;
                    }
                    _ => {}
                }
                k += 1;
                continue;
            }
            if depth == 0 {
                if let Some(close) = self.opens(k, start) {
                    stack.push(close);
                    k += 1;
                    continue;
                }
                let text = t.text.as_str();
                let closer = if matches!(text, "join_any" | "join_none") { "join" } else { text };
                if t.kind == Kind::Ident && self.is_keyword(text) && BLOCKS.iter().any(|(_, c)| *c == closer) {
                    let Some(pos) = stack.iter().rposition(|c| *c == closer) else {
                        self.i = k;
                        return;
                    };
                    stack.truncate(pos);
                    k += 1;
                    if stack.is_empty() {
                        self.i = k;
                        self.end_label();
                        if !self.at_kw("else") {
                            return;
                        }
                        k = self.i;
                    }
                    continue;
                }
            }
            k += 1;
        }
        self.i = k;
    }

    /// At a keyword closing a design unit or class other than `end` (the scope's own one was
    /// not found: closes the scope there, as at the end of the file).
    fn at_other_unit_end(&self, end: &str) -> bool {
        self.cur().is_some_and(|t| t.kind == Kind::Ident && t.text != end && UNIT_ENDS.contains(&t.text.as_str()) && self.is_keyword(&t.text))
    }

    /// The scope's end is missing: a residual error, the scope keeps its items.
    fn unclosed(&mut self, end: &str) {
        let (line, col) = self.cur().or_else(|| self.t.last()).map(|t| (t.line, t.col)).unwrap_or((0, 0));
        let at = self.cur().map(|t| t.text.clone()).unwrap_or_else(|| "<eof>".into());
        self.out.errors.push(SyntaxError { line, col, message: format!("missing `{end}` (at {at:?})") });
    }

    fn description(&mut self) -> R<()> {
        let Some(t) = self.cur().cloned() else { return Ok(()) };
        if t.kind == Kind::Ident {
            match t.text.as_str() {
                "module" | "macromodule" => return self.design_unit("endmodule"),
                "interface" if self.sv && !self.at_interface_class() => return self.design_unit("endinterface"),
                "program" if self.sv => return self.design_unit("endprogram"),
                "package" if self.sv => return self.design_unit("endpackage"),
                "primitive" => return self.primitive(),
                "config" => return self.skip_to("endconfig"),
                "class" if self.sv => return self.class_unit("class"),
                "virtual" if self.sv && self.text(self.i + 1) == "class" => {
                    self.i += 1;
                    return self.class_unit("class");
                }
                "extern" if self.text(self.i + 1) == "module" => {
                    self.i += 1;
                    return self.skip_to(";");
                }
                "timeunit" | "timeprecision" => return self.skip_to(";"),
                _ => {}
            }
        }
        // compilation-unit items: functions, tasks, declarations, imports, classes
        self.item()
    }

    fn at_interface_class(&self) -> bool {
        self.text(self.i + 1) == "class"
    }

    fn skip_to(&mut self, end: &str) -> R<()> {
        while let Some(t) = self.cur() {
            let done = t.text == end && t.kind != Kind::Str;
            self.i += 1;
            if done {
                self.end_label();
                return Ok(());
            }
        }
        self.err(format!("missing `{end}`"))
    }

    fn primitive(&mut self) -> R<()> {
        let start_line = self.line();
        self.i += 1;
        let name = self.ident()?;
        self.skip_to("endprimitive")?;
        self.out.units.push(Unit { kind: "primitive".into(), name: name_of(&name), line: name.line, col: name.col, start_line, end_line: self.prev_line(), parent: self.unit });
        Ok(())
    }

    fn design_unit(&mut self, end: &str) -> R<()> {
        let start_line = self.line();
        let start_tok = self.i;
        let kind = self.text(self.i).to_owned();
        self.i += 1;
        if self.at_kw("static") || self.at_kw("automatic") {
            self.i += 1;
        }
        let name = self.ident()?;
        let index = self.out.units.len();
        self.out.units.push(Unit { kind: if kind == "macromodule" { "module".into() } else { kind }, name: name_of(&name), line: name.line, col: name.col, start_line, end_line: 0, parent: self.unit });
        let outer = self.unit.replace(index);
        // header: package imports, parameter ports, ports
        while self.at_kw("import") {
            self.import()?;
        }
        if self.eat("#") {
            self.expect("(")?;
            self.region_until(&[")"], true)?;
            self.expect(")")?;
        }
        if self.at("(") {
            self.i += 1;
            self.region_until(&[")"], true)?;
            self.expect(")")?;
        }
        self.expect(";")?;
        loop {
            if self.cur().is_none() || self.at_other_unit_end(end) {
                self.unclosed(end);
                break;
            }
            if self.at_kw(end) {
                self.i += 1;
                self.end_label();
                break;
            }
            self.recover(Some(index), Self::item);
        }
        self.out.units[index].end_line = self.prev_line();
        self.out.unit_spans.push((start_tok, self.i, index));
        self.unit = outer;
        Ok(())
    }

    /// `class name [#(…)] [extends base[(…)]] [implements …]; items endclass`: methods are
    /// functions and tasks of the class unit. `kind`: class, or interface_class.
    fn class_unit(&mut self, kind: &str) -> R<()> {
        let start_line = self.line();
        let start_tok = self.i;
        self.i += 1;
        let name = self.ident()?;
        let index = self.out.units.len();
        self.out.units.push(Unit { kind: kind.into(), name: name_of(&name), line: name.line, col: name.col, start_line, end_line: 0, parent: self.unit });
        let outer = self.unit.replace(index);
        let header = self.i;
        self.region_until(&[";"], false)?;
        // a macro of unknown text in the header may name a base
        if (header..self.i).any(|k| self.t[k].kind == Kind::Opaque) {
            self.out.class_macros.push(ClassMacro { unit: Some(index), header: true, line: name.line });
        }
        self.supertypes(index, header, self.i);
        self.expect(";")?;
        loop {
            if self.cur().is_none() || self.at_other_unit_end("endclass") {
                self.unclosed("endclass");
                break;
            }
            if self.at_kw("endclass") {
                self.i += 1;
                self.end_label();
                break;
            }
            self.recover(Some(index), Self::class_item);
        }
        self.out.units[index].end_line = self.prev_line();
        self.out.unit_spans.push((start_tok, self.i, index));
        self.unit = outer;
        Ok(())
    }

    /// the `extends`/`implements` clauses of a class header (tokens `from..to`
    /// at depth 0): each `[p::]Name [#(…)] [(…)]`, comma separated.
    fn supertypes(&mut self, unit: usize, from: usize, to: usize) {
        let mut k = from;
        let mut relation: Option<&'static str> = None;
        while k < to {
            match self.text(k) {
                "(" | "[" | "{" => {
                    k = self.matching(k).map_or(to, |c| c + 1);
                    continue;
                }
                "extends" | "implements" if self.is_keyword(self.text(k)) => {
                    relation = Some(if self.text(k) == "extends" { "extends" } else { "implements" });
                    k += 1;
                }
                "," if relation.is_some() => k += 1,
                _ => {
                    let Some(rel) = relation else {
                        k += 1;
                        continue;
                    };
                    if !self.is_ident(k) {
                        relation = None;
                        k += 1;
                        continue;
                    }
                    let (scope, at) = if self.text(k + 1) == "::" && self.is_ident(k + 2) { (Some(self.text(k).to_owned()), k + 2) } else { (None, k) };
                    let t = self.t[at].clone();
                    let name = name_of(&t);
                    let parameter = scope.is_none() && self.type_params.iter().any(|(u, n)| *u == unit && *n == name);
                    if !parameter {
                        self.out.supertypes.push(Supertype { unit, relation: rel.into(), name, scope, line: t.line, col: t.col });
                    } else {
                        // a base that is a type parameter is not a known class
                        self.out.class_macros.push(ClassMacro { unit: Some(unit), header: true, line: t.line });
                    }
                    k = at + 1;
                    if self.text(k) == "#" && self.text(k + 1) == "(" {
                        k = self.matching(k + 1).map_or(to, |c| c + 1);
                    }
                    if self.text(k) == "(" {
                        k = self.matching(k).map_or(to, |c| c + 1);
                    }
                }
            }
        }
    }

    fn class_item(&mut self) -> R<()> {
        // qualifiers
        let start_line = self.line();
        let mut prototype = false;
        let mut pure = false;
        let mut virt = false;
        let mut fixed = false;
        while let Some(t) = self.cur() {
            match t.text.as_str() {
                "virtual" | "static" | "protected" | "local" | "rand" | "randc" | "const" if t.kind == Kind::Ident => {
                    virt |= t.text == "virtual";
                    fixed |= t.text == "static";
                    self.i += 1;
                }
                "pure" | "extern" if t.kind == Kind::Ident => {
                    prototype = true;
                    pure |= t.text == "pure";
                    self.i += 1;
                }
                _ => break,
            }
        }
        // an item that is a macro of unknown text may declare members
        if let Some(t) = self.cur().filter(|t| t.kind == Kind::Opaque) {
            let line = t.line;
            self.out.class_macros.push(ClassMacro { unit: self.unit, header: false, line });
        }
        // `` `uvm_object_utils(c) `` without `;`
        if self.cur().is_some_and(|t| t.kind == Kind::Opaque) && self.macro_standalone() {
            return self.macro_use();
        }
        if self.at_kw("function") || self.at_kw("task") {
            if prototype {
                // a prototype: no body (a declaration, never a function of the scope)
                let kind = self.text(self.i).to_owned();
                let name = self.prototype_name();
                // the prototype's name and ports are declarations, not calls
                let calls = self.out.calls.len();
                self.region_until(&[";"], false)?;
                self.out.calls.truncate(calls);
                // also a prototype of a class-body fragment (no unit)
                if let Some(name) = name {
                    let end_line = self.line();
                    let unit = self.unit;
                    self.out.prototypes.push(Prototype { unit, kind, name: name_of(&name), pure, is_virtual: virt || pure, is_static: fixed, line: name.line, col: name.col, start_line, end_line });
                }
                return self.expect(";");
            }
            let (kind, end) = if self.at_kw("function") { ("function", "endfunction") } else { ("task", "endtask") };
            self.method_virtual = virt;
            self.method_static = fixed;
            return self.function(kind, end);
        }
        if self.at_kw("constraint") {
            // `constraint name { … }` (or a prototype `;`)
            self.i += 1;
            self.ident_any()?;
            if self.at("{") {
                let close = self.matching(self.i).ok_or_else(|| SyntaxError { line: self.line(), col: 0, message: "unbalanced `{`".into() })?;
                self.i = close + 1;
                return Ok(());
            }
            return self.expect(";");
        }
        if self.sv && self.at_kw("typedef") {
            self.typedef();
        }
        match self.text(self.i) {
            "class" => self.class_unit("class"),
            "covergroup" => self.skip_to("endgroup"),
            ";" => {
                self.i += 1;
                Ok(())
            }
            _ => {
                self.region_until(&[";"], false)?;
                self.expect(";")
            }
        }
    }

    // ---- items ---------------------------------------------------------------------------

    /// A module (or generate, or compilation-unit) item.
    fn item(&mut self) -> R<()> {
        let Some(t) = self.cur().cloned() else { return Ok(()) };
        if t.kind == Kind::Op {
            return match t.text.as_str() {
                ";" => {
                    self.i += 1;
                    Ok(())
                }
                _ => self.err("unexpected token at item level"),
            };
        }
        // an elaboration system task as an item (IEEE 1800-2017 §20.11)
        if t.kind == Kind::System && matches!(t.text.as_str(), "$fatal" | "$error" | "$warning" | "$info") {
            self.i += 1;
            if self.at("(") {
                self.paren_region()?;
            }
            return self.expect(";");
        }
        // a class item of a fragment file (included in a class body)
        if self.sv && self.unit.is_none() && self.func.is_none() && self.class_only_item() {
            self.class_fragment = true;
            let result = self.class_item();
            self.class_fragment = false;
            return result;
        }
        if t.kind == Kind::Opaque {
            // at `$unit`, an item of a possible class-body fragment
            if self.unit.is_none() && self.func.is_none() {
                self.out.class_macros.push(ClassMacro { unit: None, header: false, line: t.line });
            }
            // a macro of unknown text as a module type: an instance
            if self.at_instance() {
                return self.instances();
            }
            // `` `ASSERT(…) `` with or without `;`
            if self.macro_standalone() {
                return self.macro_use();
            }
            // `` `T x; `` (a declaration of a macro type), `` `M; ``
            self.region_until(&[";"], false)?;
            return self.expect(";");
        }
        if t.kind != Kind::Ident {
            return self.err("unexpected token at item level");
        }
        // label `name :` before an assertion or a block
        if self.is_ident(self.i) && self.text(self.i + 1) == ":" && self.text(self.i + 2) != ":" {
            self.i += 2;
            return self.item();
        }
        // a name of the file's language (an SV keyword is a name in a Verilog file)
        if self.is_ident(self.i) {
            return if self.at_instance() {
                self.instances()
            } else {
                self.region_until(&[";"], false)?;
                self.expect(";")
            };
        }
        match t.text.as_str() {
            "function" => self.function("function", "endfunction"),
            "task" => self.function("task", "endtask"),
            "always" | "always_comb" | "always_ff" | "always_latch" | "initial" | "final" => {
                self.i += 1;
                self.statement()
            }
            "assign" => {
                self.i += 1;
                self.region_until(&[";"], false)?;
                self.expect(";")
            }
            "generate" => {
                self.i += 1;
                while !self.at_kw("endgenerate") {
                    if self.cur().is_none() {
                        return self.err("missing `endgenerate`");
                    }
                    self.item()?;
                }
                self.i += 1;
                Ok(())
            }
            "begin" => self.generate_block(),
            "if" => {
                self.i += 1;
                self.paren_region()?;
                self.item()?;
                if self.at_kw("else") {
                    self.i += 1;
                    self.item()?;
                }
                Ok(())
            }
            "for" => {
                self.i += 1;
                self.paren_region()?;
                self.item()
            }
            "case" => {
                self.i += 1;
                self.paren_region()?;
                while !self.at_kw("endcase") {
                    if self.cur().is_none() {
                        return self.err("missing `endcase`");
                    }
                    if self.at_kw("default") {
                        self.i += 1;
                        self.eat(":");
                    } else {
                        self.region_until(&[":"], false)?;
                        self.expect(":")?;
                    }
                    self.item()?;
                }
                self.i += 1;
                Ok(())
            }
            "specify" => self.skip_to("endspecify"),
            "property" => self.skip_to("endproperty"),
            "sequence" => self.skip_to("endsequence"),
            "covergroup" => self.skip_to("endgroup"),
            "clocking" => self.skip_to("endclocking"),
            "class" => self.class_unit("class"),
            "virtual" if self.text(self.i + 1) == "class" => {
                self.i += 1;
                self.class_unit("class")
            }
            // an interface class is a unit (the target of `implements`)
            "interface" if self.text(self.i + 1) == "class" => {
                self.i += 1;
                self.class_unit("interface_class")
            }
            // `default clocking name;` names a clocking block (§14.12); `default clocking
            // [name] @(…); … endclocking` declares one (§14.3), also on one line
            "default" if self.text(self.i + 1) == "clocking" && !(self.is_ident_any(self.i + 2) && self.text(self.i + 3) == ";") => {
                self.i += 1;
                self.skip_to("endclocking")
            }
            "default" if self.text(self.i + 1) == "clocking" || self.text(self.i + 1) == "disable" => self.skip_to(";"),
            "import" => self.import(),
            // port directions and imported names: no calls
            "modport" => self.skip_to(";"),
            "export" | "typedef" | "timeunit" | "timeprecision" | "let" | "bind" | "alias" | "nettype" => {
                if t.text == "typedef" {
                    self.typedef();
                }
                self.region_until(&[";"], false)?;
                self.expect(";")
            }
            "assert" | "assume" | "cover" | "restrict" | "expect" => self.assertion(),
            "module" | "macromodule" | "interface" | "program" | "package" => {
                // nested declaration
                let end = match t.text.as_str() {
                    "interface" => "endinterface",
                    "program" => "endprogram",
                    "package" => "endpackage",
                    _ => "endmodule",
                };
                self.design_unit(end)
            }
            s if GATES.contains(&s) => self.gate_instances(),
            s if DECL_STARTS.contains(&s) => {
                self.region_until(&[";"], false)?;
                self.expect(";")
            }
            _ if self.is_ident(self.i) => {
                // `type name (…)` instance, or a declaration with a user type
                if self.at_instance() {
                    self.instances()
                } else {
                    self.region_until(&[";"], false)?;
                    self.expect(";")
                }
            }
            _ => self.err("unexpected keyword at item level"),
        }
    }

    /// at `$unit` level, an item only a class body can contain (IEEE 1800-2017 §8.3,
    /// A.1.9): qualifiers then `function`/`task` (`virtual`, `static`, `protected`, `local`, `pure`, `extern`),
    /// `constraint`, or a property with `rand`/`randc`/`protected`/`local`.
    fn class_only_item(&self) -> bool {
        let mut k = self.i;
        let mut method = false;
        let mut property = false;
        while let Some(t) = self.tok(k).filter(|t| t.kind == Kind::Ident) {
            match t.text.as_str() {
                "virtual" if matches!(self.text(k + 1), "function" | "task" | "virtual" | "protected" | "local" | "static" | "pure" | "extern") => method = true,
                "static" | "pure" | "extern" => method = true,
                "protected" | "local" | "rand" | "randc" => {
                    method = true;
                    property = true;
                }
                "const" => {}
                _ => break,
            }
            k += 1;
        }
        match self.text(k) {
            "function" | "task" => method,
            "constraint" => true,
            _ => property,
        }
    }

    /// at a use of a macro of unknown text, whether it is a whole item or
    /// statement: after its balanced `(…)` comes no `;`, operator or literal continuing it, and,
    /// without arguments, no name it would declare (`` `T x; ``).
    fn macro_standalone(&self) -> bool {
        let k = self.i + 1;
        let after = if self.text(k) == "(" {
            match self.matching(k) {
                // arguments with a `;` of their own (`` `M(x, x inside {…};) ``) are
                // statements: no expression contains one, the use is a whole statement or item
                Some(c) if (k + 1..c).any(|j| self.text(j) == ";" && self.t[j].kind == Kind::Op && self.depth_between(k + 1, j) == 0) => return true,
                Some(c) => c + 1,
                None => return false,
            }
        } else {
            k
        };
        match self.tok(after) {
            None => true,
            Some(t) => match t.kind {
                Kind::Op | Kind::Num | Kind::Str => false,
                Kind::Ident if !self.is_keyword(&t.text) => after > k,
                _ => true,
            },
        }
    }

    /// The macro use at the cursor and its arguments (calls in them are sites, as in a macro
    /// statement), with an optional `;`.
    fn macro_use(&mut self) -> R<()> {
        self.i += 1;
        if self.at("(") {
            self.paren_region()?;
        }
        self.eat(";");
        Ok(())
    }

    /// `import p::name, q::*;` or a DPI import of a function or task (§26.3, §35.5).
    fn import(&mut self) -> R<()> {
        self.import_decl(!self.generated.is_empty())
    }

    /// `block`: a package import declared in a statement block.
    fn import_decl(&mut self, block: bool) -> R<()> {
        let keyword = self.cur().map(|t| (t.line, t.col));
        self.i += 1;
        if self.cur().is_some_and(|t| t.kind == Kind::Str) {
            // `import "DPI-C" [context|pure] [c_name =] function type name(…);`: a function
            // (or task) of the scope implemented outside SystemVerilog (§35.5.4)
            let start = self.i;
            let start_line = self.line();
            let kind = (start..).take_while(|&k| self.tok(k).is_some_and(|t| t.text != ";")).find_map(|k| match self.text(k) {
                "function" => Some("function"),
                "task" => Some("task"),
                _ => None,
            });
            let mut end = start;
            while self.tok(end).is_some_and(|t| t.text != ";" && t.text != "(") {
                end += 1;
            }
            let name = (start..end).rev().find(|&k| self.is_ident_any(k));
            // the prototype is a declaration, not a call
            let calls = self.out.calls.len();
            self.region_until(&[";"], false)?;
            self.out.calls.truncate(calls);
            if let (Some(k), Some(kind)) = (name, kind) {
                let t = self.t[k].clone();
                self.out.funcs.push(Func {
                    unit: self.unit,
                    kind: kind.into(),
                    name: t.text.clone(),
                    line: t.line,
                    col: t.col,
                    start_line,
                    end_line: self.line(),
                    ports: 0,
                    complexity: ComplexityMetrics::default(),
                    class_item: false,
                    is_virtual: false,
                    is_static: false,
                    region: self.generated.last().copied(),
                });
                self.out.imports.push(Import { unit: self.unit, package: None, name: Some(t.text), block: false, func: None, at: None, end: None });
            }
            return self.expect(";");
        }
        loop {
            let package = self.ident_any()?;
            self.expect("::")?;
            let name = if self.eat("*") { None } else { Some(self.ident_any()?.text) };
            let at = if block { keyword } else { None };
            self.out.imports.push(Import { unit: self.unit, package: Some(package.text), name, block, func: if block { self.func } else { None }, at, end: None });
            // closed with its block
            if block {
                let index = self.out.imports.len() - 1;
                if let Some(frame) = self.blocks.last_mut() {
                    frame.push(index);
                }
            }
            if !self.eat(",") {
                break;
            }
        }
        self.expect(";")
    }

    /// `gate [(strength)] [#delay] [name [range]] (terminals), …;`: built-in primitives are
    /// not module instances; calls in the terminals are sites.
    fn gate_instances(&mut self) -> R<()> {
        self.i += 1;
        if self.at("(") && self.tok(self.i + 1).is_some_and(|t| t.text.ends_with('0') || t.text.ends_with('1') || t.text.starts_with("highz")) {
            self.paren_region()?;
        }
        if self.eat("#") {
            self.delay_value()?;
        }
        loop {
            if self.is_ident_any(self.i) {
                self.i += 1;
                while self.at("[") {
                    self.bracket_region()?;
                }
            }
            self.paren_region()?;
            if !self.eat(",") {
                break;
            }
        }
        self.expect(";")
    }

    /// `type [#(…)] name [range] (` at the cursor.
    fn at_instance(&self) -> bool {
        let mut k = self.i + 1;
        if self.text(k) == "#" {
            // parameter value assignment: `#(…)` or `#n`
            k += 1;
            if self.text(k) == "(" {
                k = match self.matching(k) {
                    Some(c) => c + 1,
                    None => return false,
                };
            } else {
                k += 1;
            }
        }
        if !self.is_ident(k) {
            return false;
        }
        k += 1;
        while self.text(k) == "[" {
            k = match self.matching(k) {
                Some(c) => c + 1,
                None => return false,
            };
        }
        self.text(k) == "("
    }

    /// The bracket closing the one at `k`.
    fn matching(&self, k: usize) -> Option<usize> {
        let mut depth = 0i32;
        let mut j = k;
        while let Some(t) = self.tok(j) {
            if t.kind == Kind::Op {
                match t.text.as_str() {
                    "(" | "[" | "{" => depth += 1,
                    ")" | "]" | "}" => {
                        depth -= 1;
                        if depth == 0 {
                            return Some(j);
                        }
                    }
                    _ => {}
                }
            }
            j += 1;
        }
        None
    }

    /// an instance outside a design unit is a module item of a fragment file (IEEE
    /// 1800-2017 §22.4: an included file is text of the unit that includes it).
    fn instances(&mut self) -> R<()> {
        let unit = self.unit;
        let ty = self.t[self.i].clone();
        self.i += 1;
        let (mut params, mut param_count) = (Vec::new(), 0);
        if self.eat("#") {
            if self.at("(") {
                self.i += 1;
                (params, param_count) = self.connections()?;
                self.expect(")")?;
            } else {
                self.i += 1;
                param_count = 1;
            }
        }
        loop {
            let name = self.ident()?;
            while self.at("[") {
                self.bracket_region()?;
            }
            self.expect("(")?;
            let (ports, port_count) = self.connections()?;
            self.expect(")")?;
            let opaque = ty.kind == Kind::Opaque;
            self.out.instances.push(Instance {
                unit,
                module: if opaque { ty.text.clone() } else { name_of(&ty) },
                opaque,
                name: name_of(&name),
                line: name.line,
                col: name.col,
                params: params.clone(),
                param_count,
                ports,
                port_count,
            });
            if !self.eat(",") {
                break;
            }
        }
        self.expect(";")
    }

    /// Port connections (or parameter assignments): `.name(expr)`, `.name`, `.*`, positional
    /// expressions (empty allowed). Returns the names and the count of connections.
    fn connections(&mut self) -> R<(Vec<String>, usize)> {
        let mut names = Vec::new();
        let mut count = 0;
        loop {
            if self.at(")") {
                return Ok((names, count));
            }
            count += 1;
            if self.eat(".*") {
            } else if self.at(".") && self.is_ident_any(self.i + 1) {
                names.push(self.text(self.i + 1).to_owned());
                self.i += 2;
                if self.at("(") {
                    self.paren_region()?;
                }
            } else if !self.at(",") {
                self.region_until(&[",", ")"], false)?;
            }
            if !self.eat(",") {
                return Ok((names, count));
            }
        }
    }

    fn is_ident_any(&self, k: usize) -> bool {
        self.tok(k).is_some_and(|t| t.kind == Kind::Ident)
    }

    fn generate_block(&mut self) -> R<()> {
        // the names declared in the block are visible in it only
        let from = self.cur().map_or((0, 0), |t| (t.line, t.col));
        self.out.regions.push((from, (usize::MAX, usize::MAX)));
        let region = self.out.regions.len() - 1;
        self.generated.push(region);
        let depth = self.open_block();
        self.i += 1;
        self.end_label();
        while !self.at_kw("end") {
            if self.cur().is_none() {
                return self.err("missing `end`");
            }
            self.item()?;
        }
        self.close_block(depth);
        self.generated.pop();
        self.out.regions[region].1 = self.cur().map_or((usize::MAX, usize::MAX), |t| (t.line, t.col));
        self.i += 1;
        self.end_label();
        Ok(())
    }

    /// `function`/`task` declaration (also `extern`/prototype forms are not used here).
    fn function(&mut self, kind: &str, end: &str) -> R<()> {
        let start_line = self.line();
        self.i += 1;
        if self.at_kw("automatic") || self.at_kw("static") {
            self.i += 1;
        }
        // return type and range: tokens up to the name (the identifier before `(` or `;`)
        let mut name_k = None;
        let mut k = self.i;
        while let Some(t) = self.tok(k) {
            if t.kind == Kind::Op && (t.text == "(" || t.text == ";") {
                break;
            }
            if t.kind == Kind::Op && t.text == "[" {
                k = match self.matching(k) {
                    Some(c) => c + 1,
                    None => return self.err("unbalanced `[`"),
                };
                continue;
            }
            if t.kind == Kind::Ident {
                name_k = Some(k);
            }
            k += 1;
        }
        let Some(name_k) = name_k else { return self.err("function without a name") };
        let return_type = self.return_type(self.i, name_k);
        let mut name = self.t[name_k].clone();
        name.text = name_of(&name);
        self.i = name_k + 1;
        // `C::name` (out-of-block method): a method of class C of the file, else qualified
        let mut unit = self.unit;
        if name_k >= 2 && self.text(name_k - 1) == "::" {
            let scope = self.text(name_k - 2).to_owned();
            match self.out.units.iter().position(|u| u.kind == "class" && u.name == scope) {
                Some(c) => unit = Some(c),
                None => name.text = format!("{scope}::{}", name.text),
            }
        }
        let index = self.out.funcs.len();
        self.out.funcs.push(Func {
            unit,
            kind: kind.into(),
            name: name.text,
            line: name.line,
            col: name.col,
            start_line,
            end_line: 0,
            ports: 0,
            complexity: ComplexityMetrics::default(),
            class_item: self.class_fragment,
            is_virtual: std::mem::take(&mut self.method_virtual),
            is_static: std::mem::take(&mut self.method_static),
            region: self.generated.last().copied(),
        });
        let outer = self.func.replace(index);
        let outer_complexity = self.complexity.replace(ComplexityBuilder::new());
        if let Some((k, scope)) = return_type {
            self.type_ref(k, scope);
        }
        let mut ports = 0;
        if self.at("(") {
            let close = self.matching(self.i).ok_or_else(|| SyntaxError { line: name.line, col: name.col, message: "unbalanced `(`".into() })?;
            if close > self.i + 1 {
                ports = 1 + (self.i + 1..close).filter(|&j| self.text(j) == "," && self.depth_between(self.i + 1, j) == 0).count();
            }
            self.i += 1;
            self.region_until(&[")"], true)?;
            self.expect(")")?;
        }
        self.expect(";")?;
        let depth = self.open_block();
        loop {
            if self.cur().is_none() {
                return self.err(format!("missing `{end}`"));
            }
            if self.at_kw(end) {
                self.close_block(depth);
                self.i += 1;
                self.end_label();
                break;
            }
            // non-ANSI ports are declarations
            if self.at_kw("input") || self.at_kw("output") || self.at_kw("inout") || self.at_kw("ref") {
                ports += 1 + self.commas_until_semicolon();
            }
            self.statement_or_decl()?;
        }
        self.out.funcs[index].end_line = self.prev_line();
        self.out.funcs[index].ports = ports;
        self.out.funcs[index].complexity = std::mem::replace(&mut self.complexity, outer_complexity).map(ComplexityBuilder::build).unwrap_or_default();
        self.func = outer;
        Ok(())
    }

    /// a user type `T` or `p::T` returned by the function whose header
    /// tokens before the name are `from..name_k` (without `C::` of an out-of-block method).
    fn return_type(&self, from: usize, name_k: usize) -> Option<(usize, Option<String>)> {
        if !self.sv {
            return None;
        }
        let mut end = name_k;
        if end >= from + 2 && self.text(end - 1) == "::" {
            end -= 2;
        }
        let mut words = Vec::new();
        let mut k = from;
        while k < end {
            if self.text(k) == "[" {
                k = self.matching(k)? + 1;
                continue;
            }
            if !matches!(self.text(k), "signed" | "unsigned") {
                words.push(k);
            }
            k += 1;
        }
        match words.as_slice() {
            [k] if self.is_ident(*k) => Some((*k, None)),
            [p, c, k] if self.is_ident(*p) && self.text(*c) == "::" && self.is_ident(*k) => Some((*k, Some(self.text(*p).to_owned()))),
            _ => None,
        }
    }

    /// the names a declaration gives the type at `k`: `T #(…) a = e, b;`, a port `T a`; arrays
    /// have another type.
    fn declared_with(&self, k: usize) -> Vec<String> {
        let mut out = Vec::new();
        let mut j = k + 1;
        if self.text(j) == "#" && self.text(j + 1) == "(" {
            match self.matching(j + 1) {
                Some(c) => j = c + 1,
                None => return out,
            }
        }
        while self.is_ident(j) {
            let mut name = name_of(&self.t[j]);
            j += 1;
            // `T q[$]`: the elements are of type T, not `q`
            if self.text(j) == "[" {
                match self.matching(j) {
                    Some(c) if self.text(c + 1) != "[" => {
                        name.push_str("[]");
                        j = c + 1;
                    }
                    _ => return out,
                }
            }
            if self.text(j) == "=" {
                while self.tok(j).is_some() && !matches!(self.text(j), "," | ";" | ")") {
                    j = if matches!(self.text(j), "(" | "[" | "{") { self.matching(j).unwrap_or(j) + 1 } else { j + 1 };
                }
            }
            match self.text(j) {
                ";" => {
                    out.push(name);
                    return out;
                }
                // a port, or one of several variables (told apart by the `;` that ends them)
                "," | ")" if out.is_empty() && !(self.text(j) == "," && self.is_ident(j + 1) && matches!(self.text(j + 2), "," | ";" | "=")) => {
                    out.push(name);
                    return out;
                }
                "," => {
                    out.push(name);
                    j += 1;
                }
                _ => return out,
            }
        }
        out
    }

    /// record the type name at `k` (not a `type` parameter of the scope).
    fn type_ref(&mut self, k: usize, scope: Option<String>) {
        // in a class-body fragment the class (and its base) is unknown
        if self.class_fragment {
            return;
        }
        let t = &self.t[k];
        let name = name_of(t);
        let (line, col) = (t.line, t.col);
        // an out-of-block method `T C::f` is in the scope of its class
        let scope_unit = match self.func {
            Some(f) => self.out.funcs[f].unit,
            None => self.unit,
        };
        if scope.is_none() {
            let mut unit = scope_unit;
            while let Some(u) = unit {
                if self.type_params.iter().any(|(pu, n)| *pu == u && *n == name) {
                    return;
                }
                unit = self.out.units[u].parent;
            }
        }
        let declares = self.declared_with(k);
        let fact = TypeRef { unit: scope_unit, func: self.func, name, scope, line, col, declares };
        if !self.out.type_refs.contains(&fact) {
            self.out.type_refs.push(fact);
        }
    }

    /// the type uses of the name at the cursor in a region starting at
    /// `start`: `p::T` (not a call), a cast `T'(…)`, `T [#(…)] [range] name` in a declaration
    /// position; `type T` declares a parameter.
    fn region_type_ref(&mut self, start: usize) {
        let k = self.i;
        let prev = if k > start { self.tok(k - 1) } else { None };
        let prev_text = prev.map(|t| t.text.as_str()).unwrap_or("");
        if prev_text == "type" && prev.is_some_and(|t| t.kind == Kind::Ident) {
            if let Some(u) = self.unit {
                let name = name_of(&self.t[k]);
                self.type_params.push((u, name));
            }
            return;
        }
        if self.text(k + 1) == "::" {
            return;
        }
        if prev_text == "::" && k >= 2 && self.is_ident(k - 2) && (k < 3 || self.text(k - 3) != "::") {
            let scope = self.text(k - 2).to_owned();
            self.type_ref(k, Some(scope));
            return;
        }
        if matches!(prev_text, "." | "::" | "'") {
            return;
        }
        if self.text(k + 1) == "'" && self.text(k + 2) == "(" {
            self.type_ref(k, None);
            return;
        }
        let position = match prev {
            None => true,
            Some(p) if p.kind == Kind::Op => matches!(p.text.as_str(), "(" | "," | ";" | "{"),
            Some(p) => p.kind == Kind::Ident && TYPE_PREFIXES.contains(&p.text.as_str()),
        };
        if !position {
            return;
        }
        let mut j = k + 1;
        if self.text(j) == "#" && self.text(j + 1) == "(" {
            match self.matching(j + 1) {
                Some(c) => j = c + 1,
                None => return,
            }
        }
        while self.text(j) == "[" {
            match self.matching(j) {
                Some(c) => j = c + 1,
                None => return,
            }
        }
        if self.is_ident(j) && matches!(self.text(j + 1), ";" | "=" | "," | "[" | ")") {
            self.type_ref(k, None);
        }
    }

    /// the name of the `function`/`task` prototype at the cursor (the identifier before
    /// `(` or `;`, as `function` reads it); the cursor does not move.
    fn prototype_name(&self) -> Option<Tok> {
        let mut k = self.i + 1;
        let mut name = None;
        while let Some(t) = self.tok(k) {
            if t.kind == Kind::Op && (t.text == "(" || t.text == ";") {
                break;
            }
            if t.kind == Kind::Op && t.text == "[" {
                k = self.matching(k)? + 1;
                continue;
            }
            if t.kind == Kind::Ident && !matches!(t.text.as_str(), "automatic" | "static") {
                name = Some(t.clone());
            }
            k += 1;
        }
        name
    }

    /// record the `typedef` at the cursor (IEEE 1800-2017 §6.18): the name is the last
    /// identifier outside brackets before `;` (`typedef int t;`, `typedef enum {A} e_t;`,
    /// `typedef int arr_t [4];`). A forward typedef (`typedef C;`, `typedef class C;`,
    /// `typedef enum E;`, `typedef interface class C;`) declares no type. The cursor does not
    /// move: the caller parses the declaration as before.
    fn typedef(&mut self) {
        let start_line = self.line();
        let mut depth = 0i32;
        let mut top: Vec<&Tok> = Vec::new();
        let mut bracketed = false;
        let mut k = self.i + 1;
        let end_line = loop {
            let Some(t) = self.tok(k) else { return };
            if t.kind == Kind::Op {
                match t.text.as_str() {
                    "(" | "[" | "{" => {
                        depth += 1;
                        bracketed = true;
                    }
                    ")" | "]" | "}" => depth -= 1,
                    ";" if depth == 0 => break t.line,
                    _ => {}
                }
            }
            if depth == 0 && !(t.kind == Kind::Op && matches!(t.text.as_str(), "]" | ")" | "}")) {
                top.push(t);
            }
            k += 1;
        };
        let words: Vec<&str> = top.iter().map(|t| t.text.as_str()).collect();
        let forward = !bracketed && match words.as_slice() {
            [_] => true,
            ["class" | "enum" | "struct" | "union", _] => true,
            ["interface", "class", _] => true,
            _ => false,
        };
        let name = top.iter().rev().find(|t| t.kind == Kind::Ident && !self.is_keyword(&t.text));
        if let (false, Some(name)) = (forward, name) {
            let name = (*name).clone();
            self.out.typedefs.push(Typedef { region: self.generated.last().copied().filter(|_| self.func.is_none()), unit: self.unit, func: self.func, name: name_of(&name), line: name.line, col: name.col, start_line, end_line });
        }
    }

    fn depth_between(&self, from: usize, to: usize) -> i32 {
        let mut d = 0;
        for j in from..to {
            match self.text(j) {
                "(" | "[" | "{" => d += 1,
                ")" | "]" | "}" => d -= 1,
                _ => {}
            }
        }
        d
    }

    fn commas_until_semicolon(&self) -> usize {
        let mut d = 0;
        let mut n = 0;
        let mut j = self.i;
        while let Some(t) = self.tok(j) {
            match t.text.as_str() {
                "(" | "[" | "{" => d += 1,
                ")" | "]" | "}" => d -= 1,
                "," if d == 0 => n += 1,
                ";" if d == 0 => break,
                _ => {}
            }
            j += 1;
        }
        n
    }

    // ---- statements ----------------------------------------------------------------------

    fn statement_or_decl(&mut self) -> R<()> {
        // a package import is a block item declaration (A.2.8, data_declaration)
        if self.sv && self.at_kw("import") && self.tok(self.i + 1).is_some_and(|t| t.kind == Kind::Ident) {
            return self.import_decl(true);
        }
        if self.at_decl() {
            if self.sv && self.at_kw("typedef") {
                self.typedef();
            }
            self.region_until(&[";"], false)?;
            return self.expect(";");
        }
        self.statement()
    }

    /// A block item declaration at the cursor.
    fn at_decl(&self) -> bool {
        let Some(t) = self.cur() else { return false };
        if t.kind != Kind::Ident {
            return false;
        }
        if DECL_STARTS.contains(&t.text.as_str()) {
            return true;
        }
        // `user_type name [= …];` / `user_type [range] name;`
        if self.is_ident(self.i) {
            let mut k = self.i + 1;
            if self.text(k) == "::" && self.is_ident(k + 1) {
                k += 2;
            }
            while self.text(k) == "[" {
                match self.matching(k) {
                    Some(c) => k = c + 1,
                    None => return false,
                }
            }
            return self.is_ident(k) && matches!(self.text(k + 1), ";" | "=" | "," | "[");
        }
        false
    }

    fn statement(&mut self) -> R<()> {
        let Some(t) = self.cur().cloned() else { return self.err("missing statement") };
        if t.kind == Kind::Op {
            return match t.text.as_str() {
                ";" => {
                    self.i += 1;
                    Ok(())
                }
                "@" => {
                    self.i += 1;
                    if self.at("(") {
                        self.paren_region()?;
                    } else if self.at("@") || self.at("*") {
                        self.i += 1;
                    } else {
                        // `@name` / `@(*)` lexed as `@` `(` `*` `)`
                        self.hier_name()?;
                    }
                    self.statement()
                }
                "#" | "##" => {
                    self.i += 1;
                    self.delay_value()?;
                    self.statement()
                }
                "->" | "->>" => {
                    self.i += 1;
                    self.region_until(&[";"], false)?;
                    self.expect(";")
                }
                _ => {
                    // expression statement (`{a, b} = …`, `++i;`)
                    self.region_until(&[";"], false)?;
                    self.expect(";")
                }
            };
        }
        if t.kind == Kind::Opaque {
            // `` `uvm_info(…) `` without `;` does not swallow the next statement
            if self.macro_standalone() {
                return self.macro_use();
            }
            self.region_until(&[";"], false)?;
            return self.expect(";");
        }
        if t.kind == Kind::System {
            self.region_until(&[";"], false)?;
            return self.expect(";");
        }
        if t.kind != Kind::Ident {
            return self.err("unexpected token in a statement");
        }
        // label `name :`
        if self.is_ident(self.i) && self.text(self.i + 1) == ":" && self.text(self.i + 2) != ":" {
            self.i += 2;
            return self.statement();
        }
        if self.is_ident(self.i) {
            return if self.at_decl() {
                self.region_until(&[";"], false)?;
                self.expect(";")
            } else {
                self.expression_statement()
            };
        }
        match t.text.as_str() {
            "begin" | "fork" => {
                self.i += 1;
                self.end_label();
                let depth = self.open_block();
                loop {
                    if self.cur().is_none() {
                        return self.err("missing `end`");
                    }
                    if self.at_kw("end") || self.at_kw("join") || self.at_kw("join_any") || self.at_kw("join_none") {
                        self.close_block(depth);
                        self.i += 1;
                        self.end_label();
                        return Ok(());
                    }
                    self.statement_or_decl()?;
                }
            }
            "unique" | "unique0" | "priority" => {
                self.i += 1;
                self.statement()
            }
            "if" => {
                self.i += 1;
                self.cx(|c| {
                    c.add_branch();
                    c.enter_scope();
                });
                self.paren_region()?;
                self.statement()?;
                if self.at_kw("else") {
                    self.i += 1;
                    self.statement()?;
                }
                self.cx(|c| c.exit_scope());
                Ok(())
            }
            "case" | "casez" | "casex" | "randcase" => {
                self.i += 1;
                self.cx(|c| {
                    c.add_branch();
                    c.enter_scope();
                });
                if t.text != "randcase" {
                    self.paren_region()?;
                }
                if self.at_kw("inside") || self.at_kw("matches") {
                    self.i += 1;
                }
                while !self.at_kw("endcase") {
                    if self.cur().is_none() {
                        return self.err("missing `endcase`");
                    }
                    self.cx(|c| c.add_branch());
                    if self.at_kw("default") {
                        self.i += 1;
                        self.eat(":");
                    } else {
                        self.region_until(&[":"], false)?;
                        self.expect(":")?;
                    }
                    self.statement()?;
                }
                self.i += 1;
                self.cx(|c| c.exit_scope());
                Ok(())
            }
            "for" | "while" | "repeat" | "foreach" => {
                self.i += 1;
                self.cx(|c| {
                    c.add_loop();
                    c.enter_scope();
                });
                self.paren_region()?;
                self.statement()?;
                self.cx(|c| c.exit_scope());
                Ok(())
            }
            "forever" => {
                self.i += 1;
                self.cx(|c| {
                    c.add_loop();
                    c.enter_scope();
                });
                self.statement()?;
                self.cx(|c| c.exit_scope());
                Ok(())
            }
            "do" => {
                self.i += 1;
                self.cx(|c| {
                    c.add_loop();
                    c.enter_scope();
                });
                self.statement()?;
                self.cx(|c| c.exit_scope());
                if !self.at_kw("while") {
                    return self.err("expected `while`");
                }
                self.i += 1;
                self.paren_region()?;
                self.expect(";")
            }
            "wait" => {
                self.i += 1;
                if self.at_kw("fork") {
                    self.i += 1;
                    return self.expect(";");
                }
                self.paren_region()?;
                self.statement()
            }
            "disable" | "return" | "break" | "continue" | "force" | "release" | "assign" | "deassign" | "expect" => {
                self.i += 1;
                if t.text == "disable" && self.at_kw("fork") {
                    self.i += 1;
                    return self.expect(";");
                }
                if t.text == "disable" {
                    // a block or task name: not a call
                    self.hier_name()?;
                    return self.expect(";");
                }
                self.region_until(&[";"], false)?;
                self.expect(";")
            }
            "assert" | "assume" | "cover" | "restrict" => self.assertion(),
            // `super.new(…);`, `this.x = …;`
            "super" | "this" => self.expression_statement(),
            "void" if self.text(self.i + 1) == "'" => {
                self.region_until(&[";"], false)?;
                self.expect(";")
            }
            _ if self.at_decl() => {
                self.region_until(&[";"], false)?;
                self.expect(";")
            }
            _ if self.is_ident(self.i) => self.expression_statement(),
            _ => self.err("unexpected keyword in a statement"),
        }
    }

    /// Immediate or concurrent assertion: `assert [#0|final|property] (…) [stmt] [else stmt]`.
    fn assertion(&mut self) -> R<()> {
        self.i += 1;
        let concurrent = self.at_kw("property") || self.at_kw("sequence");
        if concurrent || self.at_kw("final") {
            self.i += 1;
        } else if self.at("#") {
            self.i += 2;
        }
        self.paren_region()?;
        if concurrent {
            // action block
            if self.at(";") {
                self.i += 1;
                return Ok(());
            }
        }
        if self.at(";") {
            self.i += 1;
        } else if !self.at_kw("else") {
            self.statement()?;
        }
        if self.at_kw("else") {
            self.i += 1;
            self.statement()?;
        }
        Ok(())
    }

    /// `a.b[0].c`
    fn hier_name(&mut self) -> R<()> {
        self.ident_any()?;
        loop {
            if self.at("[") {
                self.bracket_region()?;
            } else if self.at(".") || self.at("::") {
                self.i += 1;
                self.ident_any()?;
            } else {
                return Ok(());
            }
        }
    }

    fn ident_any(&mut self) -> R<Tok> {
        if self.is_ident_any(self.i) {
            self.i += 1;
            Ok(self.t[self.i - 1].clone())
        } else {
            self.err("expected a name")
        }
    }

    fn delay_value(&mut self) -> R<()> {
        if self.at("(") {
            return self.paren_region();
        }
        if self.at("[") {
            return self.bracket_region();
        }
        // number, identifier, time literal, `1step`
        self.i += 1;
        Ok(())
    }

    /// An expression statement: assignment, increment, task enable or call.
    fn expression_statement(&mut self) -> R<()> {
        let start = self.i;
        // a task enable without arguments: `name;` or `a.b.name;`
        let mut k = self.i;
        let mut qualified = false;
        while self.is_ident_any(k) && matches!(self.text(k + 1), "." | "::") {
            k += 2;
            qualified = true;
        }
        if self.is_ident_any(k) && self.text(k + 1) == ";" {
            let t = self.t[k].clone();
            let _ = start;
            // `p::t;` names its package (or class) scope
            let scope = (k == self.i + 2 && self.text(k - 1) == "::").then(|| self.text(self.i).to_owned());
            self.out.calls.push(Call { unit: self.unit, func: self.func, name: name_of(&t), qualified, scope, line: t.line, col: t.col, args: 0, class_item: self.class_fragment,
                receiver: (k == start + 2 && self.text(k - 1) == ".").then(|| self.text(start).to_owned()) });
            self.i = k + 2;
            return Ok(());
        }
        self.region_until(&[";"], false)?;
        self.expect(";")
    }

    // ---- expressions -----------------------------------------------------------------------

    fn paren_region(&mut self) -> R<()> {
        self.expect("(")?;
        self.region_until(&[")"], true)?;
        self.expect(")")
    }

    fn bracket_region(&mut self) -> R<()> {
        self.expect("[")?;
        self.region_until(&["]"], true)?;
        self.expect("]")
    }

    /// Tokens up to one of `ends` at bracket depth 0 (not consumed), recording calls.
    /// `inside_brackets`: the region is enclosed by a bracket whose close is the end.
    fn region_until(&mut self, ends: &[&str], inside_brackets: bool) -> R<()> {
        let mut depth = 0i32;
        let start = self.i;
        loop {
            let Some(t) = self.cur().cloned() else { return self.err(format!("missing `{}`", ends[0])) };
            if t.kind == Kind::Op && depth == 0 && ends.contains(&t.text.as_str()) {
                return Ok(());
            }
            if t.kind == Kind::Op {
                match t.text.as_str() {
                    "(" | "[" | "{" => depth += 1,
                    ")" | "]" | "}" => {
                        depth -= 1;
                        if depth < 0 {
                            return self.err("unbalanced bracket");
                        }
                    }
                    // `for (i = 0; …)` headers are bracketed
                    ";" if depth == 0 && !inside_brackets => return self.err(format!("expected `{}`", ends[0])),
                    _ => {}
                }
                self.i += 1;
                continue;
            }
            if self.sv && t.kind == Kind::Ident && !self.is_keyword(&t.text) && self.text(self.i + 1) != "(" {
                self.region_type_ref(start);
            }
            if t.kind == Kind::Ident && !self.is_keyword(&t.text) && self.text(self.i + 1) == "(" {
                // a call unless it is a member or a named argument (`.name(`)
                let prev = if self.i > 0 { Some(&self.t[self.i - 1]) } else { None };
                let after_dot = prev.is_some_and(|p| p.kind == Kind::Op && p.text == ".");
                let member = after_dot && self.i >= 2 && {
                    let pp = &self.t[self.i - 2];
                    pp.kind == Kind::Ident || (pp.kind == Kind::Op && (pp.text == ")" || pp.text == "]"))
                };
                let scoped = prev.is_some_and(|p| p.kind == Kind::Op && p.text == "::");
                if !after_dot || member {
                    let close = self.matching(self.i + 1);
                    let args = match close {
                        Some(c) if c > self.i + 2 => 1 + (self.i + 2..c).filter(|&j| self.text(j) == "," && self.depth_between(self.i + 2, j) == 0).count(),
                        _ => 0,
                    };
                    let simple_scope = self.i < 3 || !matches!(self.text(self.i - 3), "::" | ".");
                    let scope = (scoped && simple_scope).then(|| self.text(self.i - 2).to_owned());
                    let receiver = (member && simple_scope && self.t[self.i - 2].kind == Kind::Ident).then(|| self.text(self.i - 2).to_owned())
                        // `q[i].f(…)`
                        .or_else(|| {
                            let mut open = self.i.checked_sub(3).filter(|_| member && self.text(self.i - 2) == "]")?;
                            let mut depth = 1;
                            while depth > 0 {
                                match self.text(open) {
                                    "]" => depth += 1,
                                    "[" => depth -= 1,
                                    _ => {}
                                }
                                open = open.checked_sub(1)?;
                            }
                            let before = open.checked_sub(1).map_or("", |b| self.text(b));
                            (self.t[open].kind == Kind::Ident && !matches!(before, "." | "::")).then(|| format!("{}[]", self.text(open)))
                        });
                    self.out.calls.push(Call { unit: self.unit, func: self.func, name: name_of(&t), qualified: member || scoped, scope, line: t.line, col: t.col, args, class_item: self.class_fragment, receiver });
                }
            }
            self.i += 1;
        }
    }
}
