// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
// token and node kinds of
// JuliaSyntax (JuliaSyntax/src/julia/kinds.jl), in the same order so that category
// ranges (`BEGIN_x <= k <= END_x`) carry over unchanged. `name()` is the JuliaSyntax
// spelling, compared with the oracle.

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u16)]
pub enum K {
    Comment,
    Whitespace,
    NewlineWs,
    // identifiers
    Identifier,
    Operator,
    Placeholder,
    StrMacroName,
    CmdMacroName,
    // keywords
    Baremodule,
    Begin,
    Break,
    Const,
    Continue,
    Do,
    Export,
    For,
    Function,
    Global,
    If,
    Import,
    Let,
    Local,
    Macro,
    Module,
    Quote,
    Return,
    Struct,
    Try,
    Typegroup,
    Using,
    While,
    // block continuation keywords
    Catch,
    Finally,
    Else,
    Elseif,
    End,
    // contextual keywords
    Abstract,
    As,
    Doc,
    Mutable,
    Outer,
    Primitive,
    Public,
    Type,
    Var,
    VERSION,
    // literals
    Bool,
    Integer,
    BinInt,
    HexInt,
    OctInt,
    Float,
    Float32,
    String,
    Char,
    CmdString,
    // delimiters
    At,
    Comma,
    Semicolon,
    LBracket,
    RBracket,
    LBrace,
    RBrace,
    LParen,
    RParen,
    DQuote,
    TripleDQuote,
    Backtick,
    TripleBacktick,
    // operators
    ErrorInvalidOperator,
    ErrorStarStar,
    // assignments
    Eq,
    DotEq,
    ColonEq,
    Tilde,
    ColonEqU,
    EqEqColonU,
    EqColonU,
    OpEq,
    DotOpEq,
    Question,
    OrOr,
    DotOrOr,
    AndAnd,
    DotAndAnd,
    Subtype,
    Supertype,
    DoubleColon,
    Dot,
    DotDot,
    In,
    Isa,
    Where,
    Not,
    Prime,
    DotPrime,
    Arrow,
    LongArrow,
    Colon,
    Plus,
    PlusPct,
    PlusPlus,
    Star,
    StarPct,
    Lt,
    Gt,
    Dollar,
    Minus,
    MinusPct,
    Amp,
    ElementOf,
    StarOp,
    PlusMinus,
    MinusPlus,
    NotU,
    Sqrt,
    Cbrt,
    Fourthroot,
    // syntax kinds
    Block,
    Call,
    Dotcall,
    Comparison,
    Curly,
    Juxtapose,
    StringN,
    Cmdstring,
    CharN,
    Macrocall,
    Parameters,
    Kw,
    Toplevel,
    Tuple,
    Ref,
    Vect,
    Parens,
    Importpath,
    Meta,
    Braces,
    Bracescat,
    Hcat,
    Vcat,
    Ncat,
    TypedHcat,
    TypedVcat,
    TypedNcat,
    Row,
    Nrow,
    Splat,
    DotsIdentifier,
    Generator,
    Filter,
    Iteration,
    Comprehension,
    TypedComprehension,
    MacroName,
    Wrapper,
    // special
    Tombstone,
    None,
    EndMarker,
    // errors
    Incomplete,
    ErrorEofMultiComment,
    ErrorInvalidNumericConstant,
    ErrorHexFloatMustContainP,
    ErrorAmbiguousNumericConstant,
    ErrorAmbiguousNumericDotMultiply,
    ErrorInvalidInterpolationTerminator,
    ErrorNumericOverflow,
    ErrorInvalidEscapeSequence,
    ErrorOverLongCharacter,
    ErrorInvalidUTF8,
    ErrorInvisibleChar,
    ErrorIdentifierStart,
    ErrorUnknownCharacter,
    ErrorBidiFormatting,
    Error,
}

pub use K::*;

impl K {
    pub fn name(self) -> &'static str {
        match self {
            Comment => "Comment",
            Whitespace => "Whitespace",
            NewlineWs => "NewlineWs",
            Identifier => "Identifier",
            Operator => "Operator",
            Placeholder => "Placeholder",
            StrMacroName => "StrMacroName",
            CmdMacroName => "CmdMacroName",
            Baremodule => "baremodule",
            Begin => "begin",
            Break => "break",
            Const => "const",
            Continue => "continue",
            Do => "do",
            Export => "export",
            For => "for",
            Function => "function",
            Global => "global",
            If => "if",
            Import => "import",
            Let => "let",
            Local => "local",
            Macro => "macro",
            Module => "module",
            Quote => "quote",
            Return => "return",
            Struct => "struct",
            Try => "try",
            Typegroup => "typegroup",
            Using => "using",
            While => "while",
            Catch => "catch",
            Finally => "finally",
            Else => "else",
            Elseif => "elseif",
            End => "end",
            Abstract => "abstract",
            As => "as",
            Doc => "doc",
            Mutable => "mutable",
            Outer => "outer",
            Primitive => "primitive",
            Public => "public",
            Type => "type",
            Var => "var",
            VERSION => "VERSION",
            Bool => "Bool",
            Integer => "Integer",
            BinInt => "BinInt",
            HexInt => "HexInt",
            OctInt => "OctInt",
            Float => "Float",
            Float32 => "Float32",
            String => "String",
            Char => "Char",
            CmdString => "CmdString",
            At => "@",
            Comma => ",",
            Semicolon => ";",
            LBracket => "[",
            RBracket => "]",
            LBrace => "{",
            RBrace => "}",
            LParen => "(",
            RParen => ")",
            DQuote => "\"",
            TripleDQuote => "\"\"\"",
            Backtick => "`",
            TripleBacktick => "```",
            ErrorInvalidOperator => "ErrorInvalidOperator",
            ErrorStarStar => "Error**",
            Eq => "=",
            DotEq => ".=",
            ColonEq => ":=",
            Tilde => "~",
            ColonEqU => "≔",
            EqEqColonU => "⩴",
            EqColonU => "≕",
            OpEq => "op=",
            DotOpEq => ".op=",
            Question => "?",
            OrOr => "||",
            DotOrOr => ".||",
            AndAnd => "&&",
            DotAndAnd => ".&&",
            Subtype => "<:",
            Supertype => ">:",
            DoubleColon => "::",
            Dot => ".",
            DotDot => "..",
            In => "in",
            Isa => "isa",
            Where => "where",
            Not => "!",
            Prime => "'",
            DotPrime => ".'",
            Arrow => "->",
            LongArrow => "-->",
            Colon => ":",
            Plus => "+",
            PlusPct => "+%",
            PlusPlus => "++",
            Star => "*",
            StarPct => "*%",
            Lt => "<",
            Gt => ">",
            Dollar => "$",
            Minus => "-",
            MinusPct => "-%",
            Amp => "&",
            ElementOf => "∈",
            StarOp => "⋆",
            PlusMinus => "±",
            MinusPlus => "∓",
            NotU => "¬",
            Sqrt => "√",
            Cbrt => "∛",
            Fourthroot => "∜",
            Block => "block",
            Call => "call",
            Dotcall => "dotcall",
            Comparison => "comparison",
            Curly => "curly",
            Juxtapose => "juxtapose",
            StringN => "string",
            Cmdstring => "cmdstring",
            CharN => "char",
            Macrocall => "macrocall",
            Parameters => "parameters",
            Kw => "kw",
            Toplevel => "toplevel",
            Tuple => "tuple",
            Ref => "ref",
            Vect => "vect",
            Parens => "parens",
            Importpath => "importpath",
            Meta => "meta",
            Braces => "braces",
            Bracescat => "bracescat",
            Hcat => "hcat",
            Vcat => "vcat",
            Ncat => "ncat",
            TypedHcat => "typed_hcat",
            TypedVcat => "typed_vcat",
            TypedNcat => "typed_ncat",
            Row => "row",
            Nrow => "nrow",
            Splat => "...",
            DotsIdentifier => "DotsIdentifier",
            Generator => "generator",
            Filter => "filter",
            Iteration => "iteration",
            Comprehension => "comprehension",
            TypedComprehension => "typed_comprehension",
            MacroName => "macro_name",
            Wrapper => "wrapper",
            Tombstone => "TOMBSTONE",
            None => "None",
            EndMarker => "EndMarker",
            Incomplete => "incomplete",
            ErrorEofMultiComment => "ErrorEofMultiComment",
            ErrorInvalidNumericConstant => "ErrorInvalidNumericConstant",
            ErrorHexFloatMustContainP => "ErrorHexFloatMustContainP",
            ErrorAmbiguousNumericConstant => "ErrorAmbiguousNumericConstant",
            ErrorAmbiguousNumericDotMultiply => "ErrorAmbiguousNumericDotMultiply",
            ErrorInvalidInterpolationTerminator => "ErrorInvalidInterpolationTerminator",
            ErrorNumericOverflow => "ErrorNumericOverflow",
            ErrorInvalidEscapeSequence => "ErrorInvalidEscapeSequence",
            ErrorOverLongCharacter => "ErrorOverLongCharacter",
            ErrorInvalidUTF8 => "ErrorInvalidUTF8",
            ErrorInvisibleChar => "ErrorInvisibleChar",
            ErrorIdentifierStart => "ErrorIdentifierStart",
            ErrorUnknownCharacter => "ErrorUnknownCharacter",
            ErrorBidiFormatting => "ErrorBidiFormatting",
            Error => "error",
        }
    }

    pub fn is_identifier(self) -> bool {
        (Identifier..=CmdMacroName).contains(&self)
    }
    pub fn is_contextual_keyword(self) -> bool {
        (Abstract..=VERSION).contains(&self)
    }
    pub fn is_error(self) -> bool {
        (Incomplete..=Error).contains(&self) || self == ErrorInvalidOperator || self == ErrorStarStar
    }
    pub fn is_keyword(self) -> bool {
        (Baremodule..=VERSION).contains(&self)
    }
    pub fn is_block_continuation_keyword(self) -> bool {
        (Catch..=End).contains(&self)
    }
    pub fn is_literal(self) -> bool {
        (Bool..=CmdString).contains(&self)
    }
    pub fn is_number(self) -> bool {
        (Bool..=Float32).contains(&self)
    }
    pub fn is_operator(self) -> bool {
        self == Operator || (ErrorInvalidOperator..=Fourthroot).contains(&self)
    }
    pub fn is_word_operator(self) -> bool {
        matches!(self, In | Isa | Where)
    }
    pub fn is_prec_assignment(self) -> bool {
        (Eq..=DotOpEq).contains(&self)
    }
    pub fn is_whitespace(self) -> bool {
        matches!(self, Whitespace | NewlineWs | Comment)
    }
    pub fn is_string_delim(self) -> bool {
        matches!(self, DQuote | TripleDQuote)
    }
    pub fn is_radical_op(self) -> bool {
        matches!(self, Sqrt | Cbrt | Fourthroot)
    }
    pub fn is_syntactic_operator(self) -> bool {
        matches!(self, AndAnd | OrOr | Dot | Splat | Arrow | Eq | ColonEq | DotEq | OpEq | DotOpEq)
    }
    pub fn is_reserved_word(self) -> bool {
        self.is_keyword() && !self.is_contextual_keyword()
    }
}

/// Operator precedence levels (`PrecedenceLevel`), stored in the numeric flags of
/// operator tokens.
pub mod prec {
    pub const NONE: u8 = 0;
    pub const ASSIGNMENT: u8 = 1;
    pub const PAIRARROW: u8 = 2;
    pub const CONDITIONAL: u8 = 3;
    pub const ARROW: u8 = 4;
    pub const LAZYOR: u8 = 5;
    pub const LAZYAND: u8 = 6;
    pub const COMPARISON: u8 = 7;
    pub const PIPE_LT: u8 = 8;
    pub const PIPE_GT: u8 = 9;
    pub const COLON: u8 = 10;
    pub const PLUS: u8 = 11;
    pub const BITSHIFT: u8 = 12;
    pub const TIMES: u8 = 13;
    pub const RATIONAL: u8 = 14;
    pub const POWER: u8 = 15;
    pub const DECL: u8 = 16;
    pub const WHERE: u8 = 17;
    pub const DOT: u8 = 18;
    pub const QUOTE: u8 = 19;
    pub const UNICODE_OPS: u8 = 20;
    pub const COMPOUND_ASSIGN: u8 = 21;
}

// Flags (parse_stream.jl, julia_parse_stream.jl)
pub const EMPTY_FLAGS: u16 = 0;
pub const TRIVIA_FLAG: u16 = 1 << 0;
pub const NON_TERMINAL_FLAG: u16 = 1 << 7;
pub const PREFIX_CALL_FLAG: u16 = 0 << 3;
pub const INFIX_FLAG: u16 = 1 << 3;
pub const PREFIX_OP_FLAG: u16 = 2 << 3;
pub const POSTFIX_OP_FLAG: u16 = 3 << 3;
pub const TRIPLE_STRING_FLAG: u16 = 1 << 8;
pub const RAW_STRING_FLAG: u16 = 1 << 9;
pub const PARENS_FLAG: u16 = 1 << 8;
pub const TRAILING_COMMA_FLAG: u16 = 1 << 9;
pub const COLON_QUOTE: u16 = 1 << 8;
pub const TOPLEVEL_SEMICOLONS_FLAG: u16 = 1 << 8;
pub const SHORT_FORM_FUNCTION_FLAG: u16 = 1 << 8;
pub const MUTABLE_FLAG: u16 = 1 << 8;
pub const BARE_MODULE_FLAG: u16 = 1 << 8;
pub const NUMERIC_FLAGS: u16 = 0xff << 8;

pub fn set_numeric_flags(n: u16) -> u16 {
    (n << 8) & NUMERIC_FLAGS
}

pub fn numeric_flags(f: u16) -> u8 {
    (f >> 8) as u8
}

pub fn call_type_flags(f: u16) -> u16 {
    f & 0b11000
}
