// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! the containers, functions,
//! tests, container-level declarations, imports and call sites of a Zig file, collected by
//! the native parser (`crate::parse`). The file is the root container (`None`); a `struct`,
//! `enum`, `union` or `opaque` is a container, named by the `const` it initializes (anonymous
//! otherwise, e.g. the type a generic function returns).

use codegraph_parser_api::ComplexityMetrics;
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct Container {
    /// struct, enum, union, opaque
    pub kind: String,
    /// The `const` it initializes (None: anonymous).
    pub name: Option<String>,
    pub parent: Option<usize>,
    pub line: usize,
    pub col: usize,
    pub start_line: usize,
    pub end_line: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct Param {
    pub name: String,
    /// Source text of the type.
    pub ty: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Func {
    /// fn or test
    pub kind: String,
    pub name: String,
    pub container: Option<usize>,
    pub is_pub: bool,
    pub line: usize,
    pub col: usize,
    pub start_line: usize,
    pub end_line: usize,
    pub params: Vec<Param>,
    /// Names declared in the body (locals, captures): a call of such a name is not a
    /// container function (Zig has no shadowing).
    pub locals: Vec<String>,
    /// the declared return type as written (`!T`, `?*T`, `E!T`; empty when absent).
    pub ret: String,
    /// every local declaration (name, initializer of a single `const/var x = …;`, else empty);
    /// `: T` when the declaration writes the type.
    pub bindings: Vec<(String, String)>,
    #[serde(skip)]
    pub complexity: ComplexityMetrics,
    #[serde(skip)]
    pub signature: String,
}

/// A container-level `const name = value;` that is not a container: an alias the lookup
/// follows (`@import("x.zig")`, `A.B`, `@This()`).
#[derive(Debug, Clone, Serialize)]
pub struct Decl {
    pub container: Option<usize>,
    pub name: String,
    pub value: String,
    pub is_fn_value: bool,
}

/// a container-level type that is not a container (`const E = error{…};`).
#[derive(Debug, Clone, Serialize)]
pub struct TypeDecl {
    /// error_set
    pub kind: String,
    pub name: String,
    pub container: Option<usize>,
    pub line: usize,
    pub col: usize,
    pub start_line: usize,
    pub end_line: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct Import {
    pub name: String,
    pub line: usize,
    pub col: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct Call {
    pub container: Option<usize>,
    pub func: Option<usize>,
    /// Source text of the callee expression.
    pub callee: String,
    pub line: usize,
    pub col: usize,
    pub args: usize,
    /// a path given as an argument or to a name: a function named, not called
    pub value: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Model {
    pub containers: Vec<Container>,
    pub funcs: Vec<Func>,
    pub decls: Vec<Decl>,
    pub imports: Vec<Import>,
    pub calls: Vec<Call>,
    pub types: Vec<TypeDecl>,
    /// named container fields with their declared type.
    pub fields: Vec<Field>,
}

/// `name: Type` of a container (None: the file's root struct).
#[derive(Debug, Clone, Serialize)]
pub struct Field {
    pub container: Option<usize>,
    pub name: String,
    /// Source text of the type.
    pub ty: String,
}

/// The model of a Zig file (a file the Zig parser rejects is an error).
pub fn build(src: &[u8]) -> Result<Model, crate::parse::SyntaxError> {
    crate::parse::parse(src)
}
