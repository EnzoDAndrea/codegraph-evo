// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! the common type-flow pass for Scala, Swift,
//! Dart, PHP and Ruby. Same rules and same evidence as the rest of the pass (`common_type_flow_v1`): the receiver of a
//! call a language resolver left open is typed only from facts written in the sources, the method is looked up on that
//! type and then on its supertypes, and an edge needs both to be unique; anything else stays open.
//!
//! Each language gives a [`Syntax`]: how its tree reads as expressions ([`Ex`]), which names a node binds ([`Bind`]),
//! the declarations of a file ([`Unit`]) and how a written type name is looked up from a place ([`At`]). Everything
//! else — scopes, fields, return types, supertypes, overloads by arity or labels, constructions — is common.
mod dart;
mod php;
mod ruby;
mod scala;
mod swift;

use crate::outside_names;
use super::{edge_props, named_children, site_id, text, Decision, MAX_FILE_BYTES};
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use codegraph_parser_api::tree_sitter::{Language, Node, Parser};
use serde_json::Value;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;

/// A source with the parent of every node of its tree: the parser finds a parent from the root, at the cost of the depth.
pub(super) struct Source<'t> {
    bytes: &'t [u8],
    parents: HashMap<usize, Node<'t>>,
}

impl std::ops::Deref for Source<'_> {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        self.bytes
    }
}

impl<'t> Source<'t> {
    fn new(root: Node<'t>, bytes: &'t [u8]) -> Self {
        let mut parents = HashMap::new();
        let mut cursor = root.walk();
        let mut above: Vec<Node<'t>> = Vec::new();
        'tree: loop {
            let node = cursor.node();
            if let Some(p) = above.last() {
                parents.insert(node.id(), *p);
            }
            if cursor.goto_first_child() {
                above.push(node);
                continue;
            }
            while !cursor.goto_next_sibling() {
                if !cursor.goto_parent() {
                    break 'tree;
                }
                above.pop();
            }
        }
        Source { bytes, parents }
    }

    fn parent(&self, node: Node<'t>) -> Option<Node<'t>> {
        self.parents.get(&node.id()).copied()
    }
}

/// Bound of nested evaluations and of supertype chains.
const MAX_DEPTH: usize = 16;
/// How many values may wait for one another: the arguments of a call are read to choose the member it calls, theirs too.
const MAX_WAITING: usize = 48;
/// The library type of a tuple.
const TUPLE: &str = "()";
/// The library type of the entry of a map: its key and its value.
const ENTRY: &str = "(key:value:)";

fn syntax(language: &str) -> Option<&'static dyn Syntax> {
    Some(match language {
        "scala" => &scala::Scala,
        "swift" => &swift::Swift,
        "dart" => &dart::Dart,
        "php" => &php::Php,
        "ruby" => &ruby::Ruby,
        _ => return None,
    })
}

/// The arguments of a call.
#[derive(Clone, Debug, Default)]
pub(super) struct Args<'t> {
    /// `None`: the member is named without an argument list (`r.opt` in Scala)
    count: Option<usize>,
    /// the member is named as a value: whatever it takes
    any: bool,
    /// Swift: the argument labels in order, and how many trailing closures follow them
    labels: Option<Vec<Option<String>>>,
    trailing: usize,
    /// the values, when each stands for the parameter at its position
    nodes: Vec<Node<'t>>,
}

impl<'t> Args<'t> {
    fn count(n: usize) -> Self {
        Args { count: Some(n), ..Args::default() }
    }

    fn of(nodes: Vec<Node<'t>>) -> Self {
        Args { count: Some(nodes.len()), nodes, ..Args::default() }
    }
}

/// An expression, as far as its type can be written in the sources.
pub(super) enum Ex<'t> {
    /// `self` / `this`
    This,
    /// `super` / `parent`: the instance seen as its superclass
    Super,
    /// a name used as a value: a local, a field of the enclosing type, a type
    Name(String),
    /// a type written where a value stands (`self::`, `Repo::`, `A::B`)
    Type(String),
    /// `receiver.name`
    Field(Node<'t>, String),
    /// a field of the enclosing instance (`@x`)
    OwnField(String),
    Call(Call<'t>),
    New(String, Args<'t>),
    /// `super(…)`, `this(…)`, `C::init` of another constructor: the superclass (`true`) or the class itself, and the name
    /// of the constructor when it has one
    Delegate(bool, Option<String>, Args<'t>),
    /// `e(…)` on a value: its `apply`, `__invoke`, or an element of a collection
    Apply(Node<'t>, Args<'t>),
    /// `a op b` as a member of `a`
    Operator(Node<'t>, String, Args<'t>),
    /// one of several values (`c ? a : b`, `a ?? b`): typed when they agree
    Either(Vec<Node<'t>>),
    Tuple(Vec<Node<'t>>),
    /// the i-th parameter of the closure this argument is (`_.m()`, `$0`)
    Implicit(Node<'t>, usize),
    /// a literal collection, by the library type it is
    List(&'static str, Vec<Node<'t>>),
    Nil,
    /// `e as T`
    Cast(String),
    /// `e!`, `e?`: the value without its optional
    Unwrap(Node<'t>),
    Await(Node<'t>),
    /// `e[i]`
    Index(Node<'t>),
    /// `T::$x`
    StaticField(String, String),
    /// a transparent form: parentheses, `try e`, `e as? T` left aside
    Same(Node<'t>),
    Other,
}

pub(super) struct Call<'t> {
    receiver: Option<Receiver<'t>>,
    name: String,
    args: Args<'t>,
}

pub(super) enum Receiver<'t> {
    Node(Node<'t>),
    /// the enclosing instance, when the grammar gives `this` no node of its own
    This,
    Super,
    /// `static::m()`, `Self.m()`
    Type(String),
}

/// A name bound by a node for one of its children.
pub(super) struct Bind<'t> {
    name: String,
    how: How<'t>,
}

#[derive(Clone)]
pub(super) enum How<'t> {
    /// the written type, and where it is written
    Typed(String, Node<'t>),
    Init(Node<'t>),
    /// `if let x = e`: the value of `e` without its optional
    Unwrapped(Node<'t>),
    /// `for x in e`: an element of `e`
    Element(Node<'t>),
    /// the i-th name of a pattern that takes `e` apart, or (`true`) each element of `e`
    Component(Node<'t>, usize, bool),
    /// the i-th parameter, without a type, of this lambda
    Parameter(Node<'t>, usize),
    /// a function defined in the function, at this line, and whether it takes arguments
    Function(usize, bool),
    /// bound, but its type is not written
    Opaque,
}

/// The syntactic facts of one file.
#[derive(Default, Debug)]
pub(super) struct Unit {
    path: String,
    /// Scala: the packages around the declarations, innermost first; PHP: the namespace; Swift: the module
    packages: Vec<String>,
    imports: Vec<Import>,
    types: Vec<TypeDecl>,
    /// type names that are aliases or local types: never looked up
    opaque_types: HashSet<String>,
    functions: Vec<Method>,
    /// variables of the file: a name, its written type or the construction it holds
    globals: Vec<Field>,
}

#[derive(Default, Debug, Clone)]
pub(super) struct Import {
    path: String,
    alias: Option<String>,
    wildcard: bool,
    /// Dart: `show`/`hide` lists; `export` directives
    show: Vec<String>,
    hide: Vec<String>,
    export: bool,
    part: bool,
    /// Scala: the bytes of the block, method or type it is written in; the others hold in the whole file
    scope: Option<(usize, usize)>,
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    #[default]
    Class,
    Interface,
    /// Scala `object`: its members are reached through its name
    Object,
    /// members added to a type declared elsewhere (Swift, Dart)
    Extension,
    /// another name of the type written as its only supertype
    Alias,
}

/// Who may use a member.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Vis {
    #[default]
    Public,
    Protected,
    /// its own file or library
    File,
    /// its own type
    Private,
}

#[derive(Default, Debug)]
pub(super) struct TypeDecl {
    name: String,
    /// the qualified name: `a.b.C`, `A\B\C`, `A::B::C`; for an extension, the extended type as written
    fqn: String,
    kind: Kind,
    /// first byte of the declaration (the key of the node), first line and line of the name (1-based)
    start: usize,
    line: usize,
    name_line: usize,
    /// superclass and interfaces as written, in order; mixins (traits, modules) looked up before them
    supers: Vec<String>,
    /// how many of `supers`, from the first, may be a superclass: the others are interfaces
    superclasses: usize,
    mixins: Vec<String>,
    params: Vec<Param>,
    fields: Vec<Field>,
    methods: Vec<Method>,
    /// Scala `case class`: `T(…)` builds it whatever its companion declares
    case_class: bool,
    /// Scala `implicit class C(x: T)`: the written `T`
    implicit_of: Option<String>,
    /// visible in its file only
    private: bool,
    /// PHP: how the traits are combined (`insteadof`, `as`)
    rules: Vec<Rule>,
    /// members added at run time: a member not found here is unknown
    dynamic: bool,
    /// the types and modules around it, innermost first
    outers: Vec<String>,
    /// declared in the body of a function, or a class without a name: known from its place only
    local: bool,
    /// members that exist for some arguments of the type only (`extension Box where T == Int`)
    constrained: bool,
    /// PHP: the properties the class writes, on any object, and `*` when a name is computed
    writes: Vec<String>,
}

#[derive(Default, Debug, Clone)]
pub(super) struct Field {
    name: String,
    ty: Option<String>,
    init: Option<Init>,
    vis: Vis,
    /// a property of the type or of its instances, where a member of the other kind may have the same name (Swift)
    is_static: Option<bool>,
}

/// `T::m insteadof U` (`alias` empty) or `T::m as n`.
#[derive(Default, Debug, Clone)]
pub(super) struct Rule {
    from: Option<String>,
    method: String,
    alias: Option<String>,
    instead_of: Vec<String>,
}

/// A type parameter and its written bound.
#[derive(Default, Debug, Clone, PartialEq)]
pub(super) struct Param {
    name: String,
    bound: Option<String>,
}

/// A value whose type is written: a construction or a call of a static factory.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Init {
    New(String),
    Static(String, String, usize),
    /// `T(…)`: what the companion of `T` builds, or a `T`
    Built(String, usize),
    /// a field of the instance (Ruby `@x ||= T.new`)
    Own(String),
    /// PHP: given to this function, which may take it by reference (``: a function not named)
    Passed(String),
    Unknown,
}

#[derive(Default, Debug, Clone)]
pub(super) struct Method {
    name: String,
    line: usize,
    name_line: usize,
    /// accepted argument counts; `None`: declared without a parameter list
    arity: Option<(usize, usize)>,
    /// Swift: (label, has a default, variadic) of each parameter
    labels: Option<Vec<(Option<String>, bool, bool)>>,
    result: Option<String>,
    /// the value a method without a written result returns, when it is its only expression
    value: Option<Init>,
    params: Vec<Param>,
    /// the written types of the parameters
    types: Vec<Option<String>>,
    is_static: bool,
    has_body: bool,
    is_ctor: bool,
    vis: Vis,
    /// Ruby: made by `attr_reader` and the like
    accessor: bool,
    /// the name has another definition than the one written (`alias`, `define_method`, a conditional `def`)
    unknown: bool,
}

/// Where a type name is written: its file and the types around it (qualified, innermost first).
#[derive(Clone)]
pub(super) struct At {
    unit: Rc<Unit>,
    outers: Vec<String>,
    /// names that are no type of the repository here: type parameters, types of a function body
    params: HashSet<String>,
    bounds: HashMap<String, String>,
    /// the arguments the receiver gives the type parameters
    given: HashMap<String, Option<Val>>,
    /// the byte it stands at, when it is known
    pos: Option<usize>,
}

impl At {
    fn new(unit: Rc<Unit>, outers: Vec<String>) -> Self {
        At { unit, outers, params: HashSet::new(), bounds: HashMap::new(), given: HashMap::new(), pos: None }
    }

    fn with(mut self, params: &[Param]) -> Self {
        for p in params {
            self.params.insert(p.name.clone());
            if let Some(b) = &p.bound {
                self.bounds.entry(p.name.clone()).or_insert_with(|| b.clone());
            }
        }
        self
    }
}

/// A written type.
#[derive(Clone, Debug, PartialEq, Default)]
pub(super) struct Written {
    name: String,
    args: Vec<Written>,
    optional: bool,
}

/// A repository type with all its parts (reopened classes, extensions).
pub(super) struct TypeInfo {
    key: String,
    name: String,
    kind: Kind,
    parts: Vec<(Rc<Unit>, usize)>,
    extensions: Vec<(Rc<Unit>, usize)>,
}

#[derive(Clone)]
enum Ty {
    Instance(Rc<TypeInfo>),
    /// the type itself (`T.m()`)
    Static(Rc<TypeInfo>),
    /// a standard wrapper or collection, by its written name
    Library(String, Vec<Option<Val>>),
}

#[derive(Clone)]
struct Val {
    ty: Ty,
    optional: bool,
    /// the type arguments of an instance of a generic type of the repository
    args: Vec<Option<Val>>,
    /// Ruby: tested, not built: the object may be of a subclass
    loose: bool,
}

impl Val {
    fn new(ty: Ty) -> Self {
        Val { ty, optional: false, args: Vec::new(), loose: false }
    }
}

/// Basic types a value of a class never has, by the names of the languages.
const BASIC: &[&str] = &["Int", "int", "Integer", "Long", "long", "Short", "Byte", "Double", "double", "Float", "float", "num", "Num", "String", "string", "str", "Boolean",
    "boolean", "Bool", "bool", "Char", "Character", "UInt", "Int64", "Int32"];

/// How a library member relates to the arguments of its type.
pub(super) enum LibraryResult {
    /// the i-th argument (optional or not)
    Arg(usize, bool),
    /// a value of the same type (`filter`, `reversed`)
    Same,
    /// the i-th argument, or the value given (`getOrElse(d)`)
    ArgOr(usize),
    /// the same type, or that of the value given (`orElse(o)`)
    SameOr,
}

/// A variable that may be written by another way than an assignment.
pub(super) struct Rewrite {
    /// `None`: every variable of the function
    variable: Option<String>,
    /// it is given to this function, which may take it by reference (``: a function not named); `None`: always
    callee: Option<String>,
    /// the first byte it may happen at
    from: usize,
    /// where it happens, when a value given after it is safe
    once: Option<usize>,
    /// only the methods of these names change
    only: Vec<String>,
}

pub(super) trait Syntax: Sync {
    fn language(&self) -> &'static str;
    fn grammar(&self) -> Language;
    /// The declarations of a file.
    fn unit(&self, root: Node, src: &Source, path: &str) -> Unit;
    fn expr<'t>(&self, node: Node<'t>, src: &Source<'t>) -> Ex<'t>;
    /// The names `parent` binds for its child `child`, the binding in force last.
    fn binds<'t>(&self, parent: Node<'t>, child: Node<'t>, src: &Source<'t>) -> Vec<Bind<'t>>;
    /// Languages whose locals belong to the function: all its bindings, a name bound twice left without a type.
    fn function_binds<'t>(&self, _node: Node<'t>, _src: &Source<'t>) -> Option<Vec<Bind<'t>>> {
        None
    }
    /// The types declared inside a function body, visible in this node only: their homonyms are not looked up there.
    fn local_types(&self, _node: Node, _src: &Source) -> Vec<String> {
        Vec::new()
    }
    /// A bare name that is not bound calls a method of `self` (Ruby).
    fn names_call_self(&self) -> bool {
        false
    }
    /// The names around `node` are not visible in it (a PHP closure without `use`).
    fn hides(&self, _node: Node, _name: &str, _src: &Source) -> bool {
        false
    }
    /// A constructor is called by its name like any method (PHP `parent::__construct()`, Ruby `super`).
    fn constructor_is_member(&self) -> bool {
        matches!(self.language(), "php" | "ruby")
    }
    /// Two method names are the same (PHP leaves the case aside).
    fn same_name(&self, a: &str, b: &str) -> bool {
        a == b
    }
    /// A variable given to a function may be changed by it (PHP `f(&$x)`).
    fn by_reference(&self) -> bool {
        false
    }
    /// Static and instance members are told apart by the call.
    fn static_members(&self) -> bool {
        true
    }
    /// Every type a written name may stand for at a place; one only when the language's lookup proves it.
    fn lookup(&self, ws: &Workspace, name: &str, at: &At, object: bool) -> Option<Rc<TypeInfo>>;
    fn written(&self, text: &str) -> Option<Written>;
    /// Node kinds of type declarations whose start is the key of a [`TypeDecl`].
    fn type_kinds(&self) -> &'static [&'static str];
    /// `self` in this type is an object of another type (a PHP trait).
    fn foreign_self(&self, _node: Node) -> bool {
        false
    }
    /// A node that is the body of a type, with a [`TypeDecl`] that starts there.
    fn type_node<'t>(&self, node: Node<'t>, _src: &Source<'t>) -> bool {
        self.type_kinds().contains(&node.kind())
    }
    /// The members of a type are visible in this child of its node (not in the arguments of its superclass).
    fn inside(&self, _child: Node) -> bool {
        true
    }
    /// A supertype outside the repository declares this member, for what is known of it (`outside_names`).
    fn may_declare(&self, written: &str, member: &str) -> bool {
        outside_names::declares(self.language(), written, member)
    }
    /// A supertype of the language itself, whose members are all known.
    fn universal(&self, _written: &str) -> bool {
        false
    }
    /// A value may be converted to the type of a parameter by a function that is not named.
    fn conversions(&self) -> bool {
        false
    }
    /// Some of the members of this supertype are known, not all.
    fn listed(&self, written: &str) -> bool {
        outside_names::listed(self.language(), written)
    }
    /// The names of the function around are not visible in it.
    fn closed_scope(&self, _node: Node) -> bool {
        false
    }
    /// Every name of the file and of its imports comes before an inherited member (Dart).
    fn lexical_first(&self) -> bool {
        false
    }
    /// A collection takes values of any type after its literal: a variable keeps the type of the elements when this use of
    /// it does not add others.
    fn keeps_elements<'t>(&self, _use: Node<'t>, _src: &Source<'t>) -> Option<bool> {
        None
    }
    /// The accessor an assignment to this member calls (`x_=`, `x=`).
    fn setter<'t>(&self, _member: Node<'t>, _name: &str, _raw: &str, _src: &Source<'t>) -> Option<String> {
        None
    }
    /// Two files share the names that are private to a file or a library.
    fn same_library(&self, _ws: &Workspace, a: &Unit, b: &Unit) -> bool {
        a.path == b.path
    }
    /// A library type name written here is the one of the standard library.
    fn standard(&self, _ws: &Workspace, _name: &str, _at: &At) -> bool {
        true
    }
    /// `List(a, b)` builds this library type.
    fn builds_library(&self, _name: &str) -> bool {
        false
    }
    /// A value of another type may become this one without a call written: a conversion, a conformance.
    fn converts(&self, _ws: &Workspace, _from: &str, _to: &TypeInfo) -> bool {
        false
    }
    /// The language writes no types: what a value is comes from the code that ran.
    fn dynamic(&self) -> bool {
        matches!(self.language(), "php" | "ruby")
    }
    /// The binding of a name is made in a place that this use can see.
    fn reaches<'t>(&self, _how: &How<'t>, _at: Node<'t>, _src: &Source<'t>) -> bool {
        true
    }
    /// A node that stands between a closure and the call that takes it: an argument list.
    fn carries(&self, node: Node) -> bool {
        matches!(node.kind(), "arguments" | "argument" | "argument_list" | "value_arguments" | "value_argument" | "call_suffix" | "block" | "named_argument" | "parenthesized_expression")
    }
    /// How many parameters a closure has.
    fn closure_arity<'t>(&self, _closure: Node<'t>, _src: &Source<'t>) -> usize {
        2
    }
    /// An expression that gives no value (`throw`).
    fn diverges(&self, _node: Node, _src: &Source) -> bool {
        false
    }
    /// The variables of a function that something may write by another way than an assignment: by name (`None`: any of them).
    fn rewrites<'t>(&self, _function: Node<'t>, _src: &Source<'t>) -> Vec<Rewrite> {
        Vec::new()
    }
    /// `self` in this closure may be another object than the one around it.
    fn rebinds_self<'t>(&self, _closure: Node<'t>, _src: &Source<'t>, _ws: &Workspace) -> bool {
        false
    }
    /// The call expression a name node belongs to: the callee's name is the node at the site's first byte.
    fn call_at<'t>(&self, name: Node<'t>, src: &Source<'t>) -> Option<Node<'t>>;
    fn eligible(&self, site: &Value) -> bool {
        !matches!(site["reason"].as_str(), Some("function_reference" | "ambiguous"))
    }
    /// a node that names a function as a value: its name, and what it is taken from.
    fn function_value<'t>(&self, _node: Node<'t>, _src: &Source<'t>) -> Option<Call<'t>> {
        None
    }
    /// Naming a member without parameters calls it.
    fn naming_calls(&self) -> bool {
        false
    }
    /// A member of the enclosing type may be named without `self`.
    fn implicit_member(&self) -> bool {
        true
    }
    /// `T(…)` builds a `T`.
    fn call_constructs(&self) -> bool {
        true
    }
    /// Methods are told apart by their arguments.
    fn overloads(&self) -> bool {
        true
    }
    /// A member of an optional value needs `?.` or an unwrapping.
    fn strict_optional(&self) -> bool {
        false
    }
    /// Instance members win over the extensions of the type.
    fn extensions_last(&self) -> bool {
        false
    }
    /// `this.m()` stays open when a repository subclass redefines `m`.
    fn closed_self(&self) -> bool {
        false
    }
    /// A name in a nested type sees the locals and members around it.
    fn nested_sees_outer(&self) -> bool {
        false
    }
    /// The code runs without an instance (a static method): only static members are named without a receiver.
    fn static_context(&self, _node: Node, _src: &Source) -> bool {
        false
    }
    fn library(&self, _ty: &str, _member: &str) -> Option<LibraryResult> {
        None
    }
    /// The basic type of a literal, by the name a parameter writes it with.
    fn literal(&self, _node: Node, _src: &Source) -> Option<&'static str> {
        None
    }
    /// A value of the first basic type is accepted where the second is written.
    fn widens(&self, _from: &str, _to: &str) -> bool {
        false
    }
    /// The first parameter of a closure given to this method of a collection is an element of it.
    fn item_closure(&self, _ty: &str, _member: &str) -> bool {
        false
    }
    /// The implicit classes in scope with a method of this name.
    fn implicit_classes(&self, _ws: &Workspace, _name: &str, _at: &At) -> Vec<(Rc<Unit>, usize)> {
        Vec::new()
    }
    /// The method `e(…)` or `e[i]` calls on an object.
    fn call_operator(&self, _index: bool) -> Option<&'static str> {
        None
    }
    /// The files whose free functions and variables of this name a file sees, its own left out.
    fn visible_files(&self, _ws: &Workspace, _name: &str, _at: &At) -> Vec<String> {
        Vec::new()
    }
    /// The files of a module that declare a free function of this name (`Module.f(…)`).
    fn module_files(&self, _ws: &Workspace, _module: &str, _name: &str, _at: &At) -> Vec<String> {
        Vec::new()
    }
    /// The argument of a sequence type that is its element.
    fn element(&self, _ty: &str) -> Option<usize> {
        None
    }
    /// The value of `e[i]` for a library type.
    fn indexed(&self, ty: &str) -> Option<LibraryResult> {
        self.element(ty).map(|i| LibraryResult::Arg(i, false))
    }
    /// Library types whose arguments are kept.
    fn is_library(&self, _ty: &str) -> bool {
        false
    }
}

/// The facts of the repository for one language, read on demand.
pub(super) struct Workspace {
    lang: &'static dyn Syntax,
    /// files by the simple names of the types they declare or extend
    by_type: HashMap<String, BTreeSet<String>>,
    /// PHP: the functions by their full name, in lower case
    full_names: HashMap<String, Vec<NodeId>>,
    /// the operators some class of the repository defines
    operators: HashSet<String>,
    /// the file nodes, by path
    file_nodes: HashMap<String, NodeId>,
    /// the functions that take a parameter by reference, by simple name (PHP)
    by_reference: HashSet<String>,
    /// files by the names of the methods and functions they declare
    by_function: HashMap<String, BTreeSet<String>>,
    pub(super) files: BTreeSet<String>,
    /// (simple name, first line, node, is a function) by file
    nodes: HashMap<String, Vec<(String, usize, NodeId, bool)>>,
    children: HashMap<NodeId, Vec<NodeId>>,
    node_type: HashMap<NodeId, (String, usize)>,
    units: RefCell<HashMap<String, Option<Rc<Unit>>>>,
    /// files by the names declared at the start of a line (`public let x`, `func f`)
    top_level: std::cell::OnceCell<HashMap<String, BTreeSet<String>>>,
    constants: std::cell::OnceCell<HashMap<String, BTreeSet<String>>>,
    types: RefCell<HashMap<String, Option<Rc<TypeInfo>>>>,
    /// supertypes by type
    supers: RefCell<HashMap<String, Rc<Supertypes>>>,
    lineages: RefCell<HashMap<String, Rc<Vec<Step>>>>,
    known: RefCell<HashMap<(String, bool), bool>>,
    /// Ruby: what the repository does to a class from outside its body
    applied: HashMap<String, crate::watcher::ruby_bindings::Applied>,
    conversions: std::cell::OnceCell<Vec<String>>,
    /// Ruby: the instance variables written by name (`instance_variable_set(:@x, …)`)
    written_by_name: std::cell::OnceCell<HashSet<String>>,
    /// PHP: the functions that give a closure another `$this`
    rebinding: std::cell::OnceCell<HashSet<String>>,
    /// Scala: the packages and the types that hold others, by qualified name
    pub(super) scopes: HashSet<String>,
    /// (file, name, first line, last line) of the functions
    spans: Vec<(String, String, usize, usize)>,
}

/// The supertypes of a type by precedence: mixins, superclass, interfaces; in each, in the order they are looked up.
#[derive(Default)]
struct Supertypes {
    groups: [Vec<Step>; 3],
}

impl Supertypes {
    fn known(&self, group: usize) -> impl Iterator<Item = &Rc<TypeInfo>> {
        self.groups[group].iter().filter_map(|s| if let Step::Type(t) = s { Some(t) } else { None })
    }
}

/// A step of the lookup of a member.
#[derive(Clone)]
enum Step {
    Type(Rc<TypeInfo>),
    /// a supertype outside the repository
    Missing(String),
}

fn last_segment(name: &str) -> &str {
    name.rsplit(['.', ':', '\\', '#']).next().unwrap_or(name)
}

impl Workspace {
    fn new(graph: &CodeGraph, lang: &'static dyn Syntax) -> Self {
        let mut ws = Workspace {
            lang,
            by_type: HashMap::new(),
            full_names: HashMap::new(),
            operators: HashSet::new(),
            file_nodes: HashMap::new(),
            by_reference: HashSet::new(),
            by_function: HashMap::new(),
            files: BTreeSet::new(),
            nodes: HashMap::new(),
            children: HashMap::new(),
            node_type: HashMap::new(),
            units: RefCell::default(),
            top_level: Default::default(),
            constants: Default::default(),
            types: RefCell::default(),
            supers: RefCell::default(),
            lineages: RefCell::default(),
            known: RefCell::default(),
            applied: if lang.language() == "ruby" { crate::watcher::ruby_bindings::applied(graph) } else { HashMap::new() },
            conversions: Default::default(),
            written_by_name: Default::default(),
            rebinding: Default::default(),
            scopes: HashSet::new(),
            spans: Vec::new(),
        };
        for (id, node) in graph.iter_nodes() {
            let p = &node.properties;
            if p.get_string("language") != Some(lang.language()) {
                continue;
            }
            let (Some(name), Some(path)) = (p.get_string("name"), p.get_string("path")) else { continue };
            if node.node_type == NodeType::CodeFile {
                ws.files.insert(path.to_owned());
                ws.file_nodes.insert(path.to_owned(), id);
                continue;
            }
            let simple = last_segment(name).to_owned();
            if lang.language() == "scala" {
                let mut scope = p.get_string("qualified_name").unwrap_or("");
                while let Some((outer, _)) = scope.rsplit_once('.') {
                    if !ws.scopes.insert(outer.to_owned()) {
                        break;
                    }
                    scope = outer;
                }
            }
            if lang.by_reference() && node.node_type == NodeType::Function {
                ws.spans.push((path.to_owned(), simple.to_ascii_lowercase(), p.get_int("line_start").unwrap_or(0).max(0) as usize, p.get_int("line_end").unwrap_or(0).max(0) as usize));
            }
            if lang.language() == "php" && node.node_type == NodeType::Function && p.get_string("parent_class").is_none() {
                if let Some(name) = p.get_string("qualified_name") {
                    ws.full_names.entry(format!("\\{}", name.to_ascii_lowercase())).or_default().push(id);
                }
            }
            if node.node_type == NodeType::Function && is_operator(&simple) {
                ws.operators.insert(simple.clone());
            }
            let line = p.get_int("line_start").unwrap_or(0).max(0) as usize;
            let function = node.node_type == NodeType::Function;
            ws.nodes.entry(path.to_owned()).or_default().push((simple.clone(), line, id, function));
            if function {
                if p.get_string("signature").is_some_and(|s| s.split_once('(').is_some_and(|(_, list)| list.contains('&'))) {
                    ws.by_reference.insert(simple.to_ascii_lowercase());
                }
                ws.by_function.entry(simple.clone()).or_default().insert(path.to_owned());
                // the extensions of a type have no node of their own: their members name it
                if let Some(owner) = p.get_string("parent_class") {
                    ws.by_type.entry(last_segment(owner).to_owned()).or_default().insert(path.to_owned());
                }
            } else {
                ws.by_type.entry(simple.clone()).or_default().insert(path.to_owned());
                ws.node_type.insert(id, (path.to_owned(), line));
                // a Dart extension is found by the type it extends
                if let Some((_, on)) = p.get_string("signature").filter(|_| p.get_string("dart_kind") == Some("extension")).and_then(|s| s.split_once(" on ")) {
                    let on = on.split(['<', '{', ' ']).next().unwrap_or("").trim();
                    ws.by_type.entry(last_segment(on).to_owned()).or_default().insert(path.to_owned());
                }
            }
        }
        for (_, edge) in graph.iter_edges() {
            if matches!(edge.edge_type, EdgeType::Extends | EdgeType::Implements)
                && ws.node_type.contains_key(&edge.source_id) && ws.node_type.contains_key(&edge.target_id) {
                ws.children.entry(edge.target_id).or_default().push(edge.source_id);
            }
        }
        ws
    }

    pub(super) fn unit(&self, path: &str) -> Option<Rc<Unit>> {
        if let Some(known) = self.units.borrow().get(path) {
            return known.clone();
        }
        let unit = parse(self.lang, path).map(|(tree, src)| {
            let mut unit = self.lang.unit(tree.root_node(), &Source::new(tree.root_node(), &src), path);
            unit.path = path.to_owned();
            Rc::new(unit)
        });
        self.units.borrow_mut().insert(path.to_owned(), unit.clone());
        unit
    }

    /// The declarations and extensions of the types with this simple name, in every file.
    /// One of the declarations of a type, by its last name, has a member or a nested type with this name.
    fn one_declares(&self, written: &str, name: &str, same: impl Fn(&str) -> bool) -> bool {
        self.declared(last_segment(written)).iter().any(|(u, i)| {
            let d = &u.types[*i];
            d.kind != Kind::Extension && (d.methods.iter().any(|m| !m.is_ctor && same(&m.name)) || d.fields.iter().any(|f| f.name == name)
                || u.types.iter().any(|t| t.name == name && t.outers.first() == Some(&d.fqn)))
        })
    }

    pub(super) fn declared(&self, simple: &str) -> Vec<(Rc<Unit>, usize)> {
        let mut out = Vec::new();
        for path in self.by_type.get(simple).into_iter().chain(self.constants().get(simple)).flatten().collect::<BTreeSet<_>>() {
            let Some(unit) = self.unit(path) else { continue };
            for (i, t) in unit.types.iter().enumerate() {
                if t.name == simple {
                    out.push((unit.clone(), i));
                }
            }
        }
        out
    }

    /// Ruby: the files that assign a class to a constant (`Point = Struct.new(…)`, `Item = Lib::Node`), which the graph
    /// does not list as a type: read as text, once.
    fn constants(&self) -> &HashMap<String, BTreeSet<String>> {
        self.constants.get_or_init(|| {
            let mut out: HashMap<String, BTreeSet<String>> = HashMap::new();
            for path in self.files.iter().filter(|_| self.lang.names_call_self()) {
                let Ok(source) = std::fs::read_to_string(path) else { continue };
                for (name, value) in source.lines().filter_map(|l| l.trim_start().split_once(" = ")) {
                    let upper = |t: &str| t.trim_start_matches("::").starts_with(|c: char| c.is_ascii_uppercase());
                    if upper(name) && upper(value) && name.chars().all(|c| c.is_alphanumeric() || c == '_') {
                        out.entry(name.to_owned()).or_default().insert(path.clone());
                    }
                }
            }
            out
        })
    }

    /// The files that declare a name at the top, after one of these keywords: read as text, once.
    pub(super) fn top_level(&self, name: &str, keywords: &[&str]) -> Vec<String> {
        let index = self.top_level.get_or_init(|| {
            let mut out: HashMap<String, BTreeSet<String>> = HashMap::new();
            for path in &self.files {
                let Ok(source) = std::fs::read_to_string(path) else { continue };
                for line in source.lines().filter(|l| l.starts_with(|c: char| c.is_alphabetic() || c == '@')) {
                    let mut words = line.split(|c: char| !(c.is_alphanumeric() || c == '_')).filter(|w| !w.is_empty());
                    if words.by_ref().take(8).any(|w| keywords.contains(&w)) {
                        if let Some(name) = words.next() {
                            out.entry(name.to_owned()).or_default().insert(path.clone());
                        }
                    }
                }
            }
            out
        });
        index.get(name).into_iter().flatten().cloned().collect()
    }

    /// The declarations with a method of this name, in every file.
    pub(super) fn members_named(&self, name: &str) -> Vec<(Rc<Unit>, usize)> {
        self.by_function.get(name).into_iter().flatten().filter_map(|p| self.unit(p)).flat_map(|u| {
            u.types.iter().enumerate().filter(|(_, d)| d.methods.iter().any(|m| m.name == name)).map(|(i, _)| (u.clone(), i)).collect::<Vec<_>>()
        }).collect()
    }

    /// The type of a key, built once from its parts.
    pub(super) fn intern(&self, key: String, build: impl FnOnce() -> Option<TypeInfo>) -> Option<Rc<TypeInfo>> {
        if let Some(known) = self.types.borrow().get(&key) {
            return known.clone();
        }
        let info = build().map(Rc::new);
        self.types.borrow_mut().insert(key, info.clone());
        info
    }

    /// A type declared once with this qualified name (its parts, for the languages that reopen classes).
    fn by_fqn(&self, fqn: &str, object: bool, reopened: bool) -> Option<Rc<TypeInfo>> {
        let key = format!("{fqn}{}", if object { "$" } else { "" });
        self.intern(key.clone(), || {
            let simple = last_segment(fqn);
            let parts: Vec<_> = self.declared(simple).into_iter()
                .filter(|(u, i)| !u.types[*i].local && u.types[*i].fqn == fqn && u.types[*i].kind != Kind::Extension && (u.types[*i].kind == Kind::Object) == object)
                .collect();
            if parts.is_empty() || parts.len() > 1 && !reopened {
                return None;
            }
            let kind = parts[0].0.types[parts[0].1].kind;
            Some(TypeInfo { key, name: simple.to_owned(), kind, parts, extensions: Vec::new() })
        })
    }

    /// Whether any type has this qualified name, declared once or more.
    fn exists(&self, fqn: &str, object: bool) -> bool {
        let key = (fqn.to_owned(), object);
        if let Some(known) = self.known.borrow().get(&key) {
            return *known;
        }
        let found = self.declared(last_segment(fqn)).iter()
            .any(|(u, i)| u.types[*i].fqn == fqn && u.types[*i].kind != Kind::Extension && (u.types[*i].kind == Kind::Object) == object);
        self.known.borrow_mut().insert(key, found);
        found
    }

    /// Scala: the lines that write a conversion (`implicit def`, `given Conversion`), read as text, once.
    pub(super) fn conversions(&self) -> &[String] {
        self.conversions.get_or_init(|| {
            self.files.iter().filter_map(|p| std::fs::read_to_string(p).ok())
                .flat_map(|s| s.lines().filter(|l| l.contains("implicit def ") || l.contains("Conversion[")).map(str::to_owned).collect::<Vec<_>>()).collect()
        })
    }

    /// Ruby: the instance variables some file writes by name, read as text, once.
    fn written_by_name(&self, variable: &str) -> bool {
        self.written_by_name.get_or_init(|| {
            let mut out = HashSet::new();
            for source in self.files.iter().filter(|_| self.lang.names_call_self()).filter_map(|p| std::fs::read_to_string(p).ok()) {
                for rest in source.split("instance_variable_set").skip(1) {
                    let name: String = rest.trim_start_matches([' ', '(', ':', '"', '\'']).chars().take_while(|c| c.is_alphanumeric() || matches!(c, '_' | '@')).collect();
                    out.insert(name);
                }
            }
            out
        }).contains(variable)
    }

    /// PHP: the functions of the repository that may give a closure another `$this`, by the text of their bodies.
    pub(super) fn rebinding(&self, function: &str) -> bool {
        self.rebinding.get_or_init(|| {
            let mut out = HashSet::new();
            for path in &self.files {
                let Some(source) = std::fs::read_to_string(path).ok().filter(|s| ["bindTo", "Closure::bind", "->call("].iter().any(|w| s.contains(w))) else { continue };
                for (i, _) in source.lines().enumerate().filter(|(_, l)| ["bindTo", "Closure::bind", "->call("].iter().any(|w| l.contains(w))) {
                    out.extend(self.spans.iter().filter(|(p, _, from, to)| p == path && *from <= i + 1 && i < *to).map(|s| s.1.clone()));
                }
            }
            out
        }).contains(function)
    }

    fn node(&self, path: &str, name: &str, lines: (usize, usize), function: bool) -> Option<NodeId> {
        let found: Vec<NodeId> = self.nodes.get(path)?.iter()
            .filter(|(n, l, _, f)| n == last_segment(name) && *f == function && lines.0 <= *l && *l <= lines.1)
            .map(|(_, _, id, _)| *id).collect();
        let [id] = found[..] else { return None };
        Some(id)
    }

    fn type_node(&self, t: &TypeInfo) -> Option<NodeId> {
        // a class reopened in several places is declared where its superclass is written
        let written: Vec<_> = t.parts.iter().filter(|(u, i)| t.parts.len() == 1 || !u.types[*i].supers.is_empty()).collect();
        let [(unit, i)] = written[..] else { return None };
        let d = &unit.types[*i];
        self.node(&unit.path, &d.name, (d.line, d.name_line), false)
    }

    /// The repository types below `t`.
    fn descendants(&self, t: &TypeInfo) -> Vec<(Rc<Unit>, usize)> {
        let mut level: Vec<NodeId> = t.parts.iter().filter_map(|(u, i)| {
            let d = &u.types[*i];
            self.node(&u.path, &d.name, (d.line, d.name_line), false)
        }).collect();
        let mut seen: HashSet<NodeId> = level.iter().copied().collect();
        let mut out = Vec::new();
        while let Some(id) = level.pop() {
            for child in self.children.get(&id).into_iter().flatten().copied() {
                if !seen.insert(child) {
                    continue;
                }
                level.push(child);
                if let Some((path, line)) = self.node_type.get(&child) {
                    if let Some(unit) = self.unit(path) {
                        if let Some(i) = unit.types.iter().position(|d| d.line <= *line && *line <= d.name_line) {
                            out.push((unit.clone(), i));
                        }
                    }
                }
            }
        }
        out
    }
}

fn parse(lang: &dyn Syntax, path: &str) -> Option<(codegraph_parser_api::tree_sitter::Tree, Vec<u8>)> {
    let metadata = std::fs::metadata(path).ok()?;
    if !metadata.is_file() || metadata.len() > MAX_FILE_BYTES {
        return None;
    }
    let src = std::fs::read(path).ok()?;
    let mut parser = Parser::new();
    parser.set_language(&lang.grammar()).ok()?;
    let tree = parser.parse(&src, None).filter(|t| src.len() < 1 << 16 || crate::watcher::type_flow::readable(t))?;
    Some((tree, src))
}

/// The member a call names.
#[derive(Clone, Copy)]
struct Wanted<'w, 't> {
    name: &'w str,
    args: &'w Args<'t>,
    statics: bool,
    extensions: bool,
    /// the only candidates of a type whose written types refuse the arguments
    refused: &'w RefCell<Vec<(Rc<Unit>, usize, usize)>>,
}

/// What a member lookup found.
enum Found {
    None,
    One(Rc<Unit>, usize, usize),
    /// several, or a type that adds members at run time
    Unknown,
    /// a supertype outside the repository may declare it
    Beyond,
}

/// What a name written without a receiver stands for.
enum Named {
    Value(Option<Val>),
    /// a function of the function around: its line, and whether it takes arguments
    Function(usize, bool),
    /// a method of this type around
    Method(Rc<TypeInfo>),
    /// bound, or inherited from outside the repository: not known to what
    Unknown,
}

struct Eval<'a> {
    ws: &'a Workspace,
    lang: &'static dyn Syntax,
    unit: Rc<Unit>,
    src: &'a Source<'a>,
    /// the locals of the functions met, by node
    functions: RefCell<HashMap<usize, HashMap<String, How<'a>>>>,
    /// the names bound at the top of the file
    globals: std::cell::OnceCell<HashMap<String, How<'a>>>,
    /// the types of the file, by first byte
    decls: HashMap<usize, usize>,
    /// the methods (type, index) and the functions of the file, by first line
    by_line: HashMap<usize, Vec<(Option<usize>, usize)>>,
    /// the values found, by node
    values: RefCell<HashMap<usize, Option<Val>>>,
    /// the nodes being evaluated: a value that depends on itself has no type
    active: RefCell<HashSet<usize>>,
    /// an evaluation stopped before its end: what it gave is not kept
    cut: std::cell::Cell<bool>,
    /// the last bindings read, by the node that makes them: the child they are for
    bindings: RefCell<HashMap<usize, (usize, Rc<Vec<Bind<'a>>>)>>,
    /// by function: the variables something may write by another way than an assignment
    rewritten: RefCell<HashMap<usize, Rc<Vec<Rewrite>>>>,
    /// by function and variable: its collection keeps the type of its elements
    kept: RefCell<HashMap<(usize, String), bool>>,
    /// the type around the code being read
    viewer: RefCell<Option<Rc<TypeInfo>>>,
    /// ... in a closure that runs as another class: `Closure::bind(function (C $c) { $c->hidden(); }, null, C::class)`
    rebound: Cell<bool>,
}

impl<'a> Eval<'a> {
    fn new(ws: &'a Workspace, lang: &'static dyn Syntax, unit: Rc<Unit>, src: &'a Source<'a>) -> Self {
        let decls = unit.types.iter().enumerate().map(|(i, d)| (d.start, i)).collect();
        let mut by_line: HashMap<usize, Vec<(Option<usize>, usize)>> = HashMap::new();
        for (i, d) in unit.types.iter().enumerate() {
            d.methods.iter().enumerate().for_each(|(j, m)| by_line.entry(m.line).or_default().push((Some(i), j)));
        }
        unit.functions.iter().enumerate().for_each(|(j, m)| by_line.entry(m.line).or_default().push((None, j)));
        Eval {
            ws, lang, unit, src, decls, by_line, functions: RefCell::default(), globals: Default::default(), values: RefCell::default(), active: RefCell::default(),
            cut: Default::default(), bindings: RefCell::default(), rewritten: RefCell::default(), kept: RefCell::default(), viewer: RefCell::default(), rebound: Cell::default(),
        }
    }

    fn parent(&self, node: Node<'a>) -> Option<Node<'a>> {
        self.src.parent(node)
    }

    /// The declaration a node is the body of.
    fn declared_at(&self, node: Node<'a>) -> Option<usize> {
        self.decls.get(&node.start_byte()).copied().filter(|_| self.lang.type_node(node, self.src))
    }

    /// The place a node stands at: the types around it and the type parameters in scope.
    fn at(&self, node: Node<'a>) -> At {
        let mut all: Vec<Param> = Vec::new();
        let mut outers = Vec::new();
        let mut n = Some(node);
        while let Some(x) = n {
            if self.lang.type_node(x, self.src) {
                if let Some(d) = self.declared_at(x).map(|i| &self.unit.types[i]) {
                    all.extend(d.params.iter().cloned());
                    if outers.is_empty() {
                        outers = std::iter::once(d.fqn.clone()).chain(d.outers.iter().cloned()).collect();
                    }
                }
            } else {
                all.extend(type_parameters(x, self.src));
                all.extend(self.lang.local_types(x, self.src).into_iter().map(|name| Param { name, bound: None }));
            }
            n = self.parent(x);
        }
        let mut at = At::new(self.unit.clone(), outers).with(&all);
        at.pos = Some(node.start_byte());
        at
    }

    /// The type around a node; `None` where `self` is an object of another type, or the type is not known.
    fn enclosing(&self, node: Node<'a>) -> Option<Rc<TypeInfo>> {
        let mut child = node;
        while let Some(x) = self.parent(child) {
            if self.lang.type_node(x, self.src) && self.lang.inside(child) {
                return if self.lang.foreign_self(x) { None } else { self.type_of_decl(&self.unit, self.declared_at(x)?) };
            }
            child = x;
        }
        None
    }

    /// The type a name stands for at a place: type parameters and the types of a function body hide the others.
    fn lookup(&self, name: &str, at: &At, object: bool) -> Option<Rc<TypeInfo>> {
        let first = name.split(['.', ':', '\\']).next().unwrap_or(name);
        if at.params.contains(first) {
            return None;
        }
        let mut t = self.lang.lookup(self.ws, name, at, object)?;
        // an alias is the type it writes
        for _ in 0..MAX_DEPTH {
            let Some((written, place)) = self.aliased(&t) else { return Some(t) };
            t = self.lang.lookup(self.ws, &written.name, &place, object).or_else(|| self.lang.lookup(self.ws, &written.name, &place, false))?;
        }
        None
    }

    /// The written type of an alias, and where it is written.
    fn aliased(&self, t: &TypeInfo) -> Option<(Written, At)> {
        let (unit, i) = t.parts.first().filter(|_| t.kind == Kind::Alias)?;
        let d = &unit.types[*i];
        let mut at = At::new(unit.clone(), d.outers.clone());
        at.pos = Some(d.start);
        Some((self.lang.written(d.supers.first()?)?, at))
    }

    fn type_of_decl(&self, unit: &Rc<Unit>, i: usize) -> Option<Rc<TypeInfo>> {
        let d = &unit.types[i];
        if d.local {
            let key = format!("{}@{}", unit.path, d.start);
            return self.ws.intern(key.clone(), || Some(TypeInfo { key, name: d.name.clone(), kind: d.kind, parts: vec![(unit.clone(), i)], extensions: Vec::new() }));
        }
        let at = At::new(unit.clone(), d.outers.clone());
        let found = self.lookup(&d.fqn, &at, d.kind == Kind::Object);
        if found.is_none() && d.kind == Kind::Extension {
            // a type outside the repository: only the members written here are known
            let key = format!("{}@{}", unit.path, d.start);
            return self.ws.intern(key.clone(), || Some(TypeInfo { key, name: d.name.clone(), kind: d.kind, parts: vec![(unit.clone(), i)], extensions: Vec::new() }));
        }
        found
    }

    /// The value of a written type.
    fn typed(&self, written: &Written, at: &At, depth: usize) -> Option<Val> {
        if depth > MAX_DEPTH {
            self.cut.set(true);
            return None;
        }
        if at.params.contains(&written.name) {
            // a type parameter: the argument the receiver gives, else a value of its bound
            let v = match (at.given.get(&written.name), at.bounds.get(&written.name)) {
                (Some(given), _) => given.clone()?,
                (None, Some(bound)) => self.typed_text(bound, at, depth + 1)?,
                (None, None) => return None,
            };
            return Some(Val { optional: v.optional || written.optional, ..v });
        }
        let args = || -> Vec<Option<Val>> { written.args.iter().map(|a| self.typed(a, at, depth + 1)).collect() };
        if let Some(t) = self.lang.lookup(self.ws, &written.name, at, false) {
            if let Some((target, place)) = self.aliased(&t) {
                // `type A[T] = B[T]`: the arguments are those of `B`
                return self.typed(&target, &place, depth + 1).map(|v| Val { optional: v.optional || written.optional, args: if v.args.is_empty() { args() } else { v.args }, ..v });
            }
            return Some(Val { ty: Ty::Instance(t), optional: written.optional, args: args(), loose: false });
        }
        (self.lang.is_library(&written.name) && self.lang.standard(self.ws, &written.name, at))
            .then(|| Val { ty: Ty::Library(written.name.clone(), args()), optional: written.optional, args: Vec::new(), loose: false })
    }

    fn typed_text(&self, text: &str, at: &At, depth: usize) -> Option<Val> {
        self.typed(&self.lang.written(text)?, at, depth)
    }

    /// The place a member of a declaration is written at; the type arguments belong to a receiver of that declaration.
    fn place(&self, unit: &Rc<Unit>, i: usize, params: &[Param], given: &[Option<Val>]) -> At {
        let d = &unit.types[i];
        let mut at = At::new(unit.clone(), std::iter::once(d.fqn.clone()).chain(d.outers.iter().cloned()).collect()).with(&d.params).with(params);
        if given.len() == d.params.len() {
            at.given = d.params.iter().map(|p| p.name.clone()).zip(given.iter().cloned()).filter(|(n, _)| !params.iter().any(|p| p.name == *n)).collect();
        }
        at
    }

    /// The type of a value written in another file.
    fn init(&self, init: &Init, at: &At, depth: usize) -> Option<Val> {
        match init {
            Init::New(ty) => self.built(self.typed_text(ty, at, depth + 1)?),
            Init::Built(name, n) => self.constructed(name, at, &Args::count(*n), depth + 1),
            Init::Static(ty, name, n) => {
                let written = self.lang.written(ty)?;
                let t = self.lookup(&written.name, at, true).or_else(|| self.lookup(&written.name, at, false))?;
                self.returned(&t, &[], name, &Args::count(*n), true, depth + 1)
            }
            Init::Own(_) | Init::Unknown | Init::Passed(_) => None,
        }
    }

    /// `T(…)`: what the `apply` of the companion object returns, else a `T`.
    fn constructed(&self, name: &str, at: &At, args: &Args<'a>, depth: usize) -> Option<Val> {
        let class = self.lookup(name, at, false);
        if let Some(object) = self.lookup(name, at, true).filter(|o| o.kind == Kind::Object) {
            match self.find_member(&object, "apply", args, false) {
                Found::None => {}
                Found::Beyond if class.as_ref().is_some_and(|c| c.parts.iter().any(|(u, i)| u.types[*i].case_class)) => {}
                Found::One(..) => return self.returned(&object, &[], "apply", args, false, depth),
                _ => return None,
            }
        }
        Some(Val::new(Ty::Instance(class?)))
    }

    /// Ruby: `T.new` gives a `T` unless the repository writes a `new` of its own.
    fn built(&self, v: Val) -> Option<Val> {
        let own = matches!(&v.ty, Ty::Instance(t) if self.lang.names_call_self() && self.own_new(t));
        (!own).then_some(v)
    }

    fn own_new(&self, t: &TypeInfo) -> bool {
        self.lineage(t).iter().any(|s| matches!(s, Step::Type(s) if self.ws.applied.get(&s.key).is_some_and(|a| a.changes("new", true))
            || s.parts.iter().any(|(u, i)| u.types[*i].methods.iter().any(|m| m.is_static && m.name == "new"))))
    }

    /// The members named `name` a type declares, then its mixins, its superclass and its interfaces; `top` when the
    /// receiver is of the type itself.
    fn find(&self, t: &TypeInfo, name: &str, args: &Args<'a>, statics: bool, top: bool) -> Found {
        let refused = RefCell::default();
        let wanted = Wanted { name, args, statics, extensions: !self.lang.extensions_last(), refused: &refused };
        let found = match self.find_in(t, &wanted, top, false, &mut HashSet::new()) {
            Found::None if self.lang.extensions_last() => self.find_in(t, &Wanted { extensions: true, ..wanted }, top, false, &mut HashSet::new()),
            found => found,
        };
        // nothing else has the name: the refusal of the only one is not certain
        let mut refused = refused.into_inner();
        match found {
            // the one of a supertype outside the repository takes them, not this one
            // (Scala: a conversion may make the argument fit)
            Found::None if refused.len() == 1 && (self.lang.conversions() || !self.lineage(t).iter().any(|s| matches!(s, Step::Missing(w) if !self.lang.universal(w)))) => refused.pop().map_or(Found::None, |(u, i, j)| Found::One(u, i, j)),
            found => found,
        }
    }

    fn find_member(&self, t: &TypeInfo, name: &str, args: &Args<'a>, statics: bool) -> Found {
        self.find(t, name, args, statics, true)
    }

    /// A member of a supertype that the type does not inherit.
    fn hidden(&self, vis: Vis, unit: &Unit) -> bool {
        match vis {
            Vis::Private => true,
            Vis::File => !self.lang.same_library(self.ws, unit, &self.unit),
            Vis::Public | Vis::Protected => false,
        }
    }

    fn find_in(&self, t: &TypeInfo, wanted: &Wanted<'_, 'a>, top: bool, mixin: bool, seen: &mut HashSet<String>) -> Found {
        // a type reached twice was already searched
        if !seen.insert(t.key.clone()) {
            return Found::None;
        }
        let Wanted { name, args, statics, extensions, refused } = *wanted;
        let applied = self.ws.applied.get(&t.key);
        if applied.is_some_and(|a| a.changes(name, statics)) {
            return Found::Unknown;
        }
        let mut own: Vec<(Rc<Unit>, usize, usize)> = Vec::new();
        // the members that exist for some arguments of the type only
        let mut some: Vec<(Rc<Unit>, usize, usize)> = Vec::new();
        for (unit, i) in t.parts.iter().chain(t.extensions.iter().filter(|_| extensions)) {
            for (j, m) in unit.types[*i].methods.iter().enumerate() {
                if !self.lang.same_name(&m.name, name) || m.is_ctor && !self.lang.constructor_is_member() || m.is_static != statics && t.kind != Kind::Object && self.lang.static_members() {
                    continue;
                }
                if !top && !mixin && self.hidden(m.vis, unit) {
                    if self.lang.by_reference() {
                        // PHP: a call of it fails, or runs `__call`
                        return Found::Unknown;
                    }
                    continue;
                }
                if m.unknown {
                    return Found::Unknown;
                }
                if !self.lang.overloads() || fits(m, args) {
                    if unit.types[*i].constrained { some.push((unit.clone(), *i, j)) } else { own.push((unit.clone(), *i, j)) }
                }
            }
        }
        if own.len() > 1 {
            // a requirement and its default: the requirement on the type itself, the default for the types below
            let with: Vec<_> = own.iter().filter(|(u, i, j)| u.types[*i].methods[*j].has_body != top).cloned().collect();
            if with.len() == 1 && t.kind == Kind::Interface {
                own = with;
            }
        }
        // the only one, when its written types refuse the arguments: a supertype may have the right one
        if !own.is_empty() && !args.nodes.is_empty() {
            let before = own.clone();
            own = self.by_types(own, args);
            if own.is_empty() && before.len() == 1 {
                refused.borrow_mut().extend(before);
            }
        }
        if !own.is_empty() && !some.is_empty() {
            return Found::Unknown;
        }
        match own.len() {
            1 => {
                let (u, i, j) = own.pop().expect("one");
                // a library outside the repository is known to have an overload of that name: it may take arguments that
                // nothing shows to be of this one
                if top && !args.nodes.is_empty() && !self.shown(&u, i, j, args) && self.lineage(t).iter().any(|s| matches!(s, Step::Missing(w) if self.lang.may_declare(w, name))) {
                    return Found::Beyond;
                }
                return Found::One(u, i, j);
            }
            0 => {}
            _ => return Found::Unknown,
        }
        if t.parts.iter().any(|(u, i)| u.types[*i].dynamic) {
            return Found::Unknown;
        }
        if applied.is_some_and(|a| a.includes) {
            return Found::Beyond;
        }
        // PHP trait rules: `as` gives a member of a trait another name, `insteadof` chooses between traits
        for (u, i) in &t.parts {
            let d = &u.types[*i];
            for rule in &d.rules {
                let names = rule.alias.as_deref().map_or(rule.instead_of.is_empty(), |a| !self.lang.same_name(a, name));
                if names || rule.alias.is_none() && !self.lang.same_name(&rule.method, name) {
                    continue;
                }
                let at = At::new(u.clone(), d.outers.clone());
                let of = |m: &String| self.lookup(m, &at, false);
                let hits: Vec<_> = d.mixins.iter().filter(|m| rule.from.as_ref().is_none_or(|f| f == *m)).filter_map(of)
                    .filter_map(|m| match self.find_in(&m, &Wanted { name: &rule.method, ..*wanted }, false, true, &mut HashSet::new()) {
                        Found::One(a, b, c) => Some((a, b, c)),
                        _ => None,
                    }).collect();
                return match &hits[..] {
                    [(a, b, c)] => Found::One(a.clone(), *b, *c),
                    _ => Found::Unknown,
                };
            }
        }
        let mut fallback: Option<(Rc<Unit>, usize, usize)> = None;
        // a supertype that comes before the ones that follow, of a library whose names are known, not all of them: `UIView`
        let mut before = false;
        let mut missing = false;
        for (g, group) in self.supertypes(t).groups.iter().enumerate() {
            let mut found: Vec<(Rc<Unit>, usize, usize)> = Vec::new();
            for s in group {
                let s = match s {
                    Step::Type(s) => s,
                    // the member may be its own
                    Step::Missing(w) if self.outside(w, name) => return Found::Beyond,
                    Step::Missing(w) => {
                        before |= self.lang.listed(w);
                        missing = true;
                        continue;
                    }
                };
                match self.find_in(s, wanted, false, g == 0, seen) {
                    Found::None => {}
                    Found::One(..) if before => return Found::Beyond,
                    // Dart: `implements` gives no body: the superclass or the mixin that is not here has it
                    Found::One(u, i, j) if g == 2 && missing && self.lang.lexical_first() && u.types[i].methods[j].has_body => return Found::Beyond,
                    Found::Unknown => return Found::Unknown,
                    Found::Beyond => return Found::Beyond,
                    Found::One(u, i, j) => {
                        if !found.iter().any(|(v, k, l)| Rc::ptr_eq(v, &u) && *k == i && *l == j) {
                            found.push((u, i, j));
                        }
                    }
                }
                // the last mixin written comes first; the traits of PHP stand side by side
                if g == 0 && !self.lang.by_reference() && found.last().is_some_and(|(u, i, j)| u.types[*i].methods[*j].has_body) {
                    break;
                }
            }
            if found.len() > 1 {
                found.retain(|(u, i, j)| u.types[*i].methods[*j].has_body);
                if found.len() != 1 {
                    return Found::Unknown;
                }
            }
            if let Some(f) = found.pop() {
                if !some.is_empty() {
                    return Found::Unknown;
                }
                if f.0.types[f.1].methods[f.2].has_body {
                    return Found::One(f.0, f.1, f.2);
                }
                fallback.get_or_insert(f);
            }
        }
        if fallback.is_none() && some.len() == 1 {
            fallback = some.pop();
        }
        fallback.map_or(Found::None, |f| Found::One(f.0, f.1, f.2))
    }

    /// The type of every argument is known.
    fn shown(&self, u: &Rc<Unit>, i: usize, j: usize, args: &Args<'a>) -> bool {
        u.types[i].methods[j].types.len() >= args.nodes.len() && args.nodes.iter().all(|n| self.lang.literal(*n, self.src).is_some() || self.type_of(*n, 1).is_some())
    }

    /// The overloads whose written parameter types accept every argument of a known type; an exact one wins over one that
    /// widens. An unknown argument excludes none.
    fn by_types(&self, own: Vec<(Rc<Unit>, usize, usize)>, args: &Args<'a>) -> Vec<(Rc<Unit>, usize, usize)> {
        let mut fit: Vec<(bool, (Rc<Unit>, usize, usize))> = Vec::new();
        for (u, i, j) in own {
            let m = &u.types[i].methods[j];
            let at = self.place(&u, i, &m.params, &[]);
            let mut exact = true;
            if args.nodes.len() != m.types.len() && !(m.types.len() == 1 && args.nodes.len() > 1) {
                // defaults or repeated parameters: the positions are not told apart
                fit.push((false, (u, i, j)));
                continue;
            }
            let accepted = args.nodes.iter().enumerate().all(|(k, node)| match m.types.get(k).or(m.types.last()) {
                Some(Some(written)) => match self.accepts(written, *node, &at) {
                    Some(e) => {
                        exact &= e;
                        true
                    }
                    None => false,
                },
                _ => {
                    exact = false;
                    true
                }
            });
            if accepted {
                fit.push((exact, (u, i, j)));
            }
        }
        if fit.iter().filter(|(e, _)| *e).count() == 1 {
            fit.retain(|(e, _)| *e);
        }
        fit.into_iter().map(|(_, f)| f).collect()
    }

    /// Whether a parameter accepts a value: exactly (`true`), or by widening or for all that is known.
    fn accepts(&self, written: &str, node: Node<'a>, at: &At) -> Option<bool> {
        let Some(w) = self.lang.written(written) else { return Some(false) };
        if at.params.contains(&w.name) {
            return Some(false);
        }
        let parameter = self.typed(&w, at, 1);
        if let Some(basic) = self.lang.literal(node, self.src) {
            return match parameter {
                Some(Val { ty: Ty::Instance(t), .. }) if self.lang.converts(self.ws, basic, &t) => Some(false),
                Some(_) => None,
                None if w.name == basic => Some(true),
                None if self.lang.widens(basic, &w.name) => Some(false),
                None if BASIC.contains(&w.name.as_str()) => None,
                None => Some(false),
            };
        }
        let Some(v) = self.type_of(node, 1) else { return Some(false) };
        match (&v.ty, parameter.map(|p| p.ty)) {
            (Ty::Instance(a), Some(Ty::Instance(b))) if a.key == b.key => Some(true),
            (Ty::Instance(a), Some(Ty::Instance(b))) => if self.below(a, &b) { Some(false) } else if self.closed(a) && !self.lang.converts(self.ws, &a.name, &b) { None } else { Some(false) },
            (Ty::Instance(a), Some(_)) => if self.closed(a) { None } else { Some(false) },
            (Ty::Instance(_) | Ty::Library(..), None) if BASIC.contains(&w.name.as_str()) => None,
            _ => Some(false),
        }
    }

    /// The method of the one implicit class in scope that takes a value of the type.
    fn implicit_member(&self, t: &TypeInfo, name: &str, args: &Args<'a>, node: Node<'a>) -> Found {
        let mut found = Vec::new();
        for (u, i) in self.lang.implicit_classes(self.ws, name, &self.at(node)) {
            let d = &u.types[i];
            let at = At::new(u.clone(), d.outers.clone()).with(&d.params);
            let takes = d.implicit_of.as_deref().and_then(|w| self.typed_text(w, &at, 1));
            let Some(Val { ty: Ty::Instance(of), .. }) = takes else { continue };
            if of.key == t.key || self.below(t, &of) {
                found.extend(d.methods.iter().enumerate().filter(|(_, m)| m.name == name && fits(m, args)).map(|(j, _)| (u.clone(), i, j)));
            }
        }
        match found.len() {
            0 => Found::None,
            1 => found.pop().map_or(Found::None, |(u, i, j)| Found::One(u, i, j)),
            _ => Found::Unknown,
        }
    }

    /// `a` is written, through repository types, as a subtype of `b`.
    fn below(&self, a: &TypeInfo, b: &TypeInfo) -> bool {
        self.lineage(a).iter().skip(1).any(|s| matches!(s, Step::Type(t) if t.key == b.key))
    }

    fn supertypes(&self, t: &TypeInfo) -> Rc<Supertypes> {
        if let Some(known) = self.ws.supers.borrow().get(&t.key) {
            return known.clone();
        }
        // a type that reaches itself through its supertypes has none on that way
        self.ws.supers.borrow_mut().insert(t.key.clone(), Rc::default());
        let groups = Rc::new(self.read_supertypes(t));
        self.ws.supers.borrow_mut().insert(t.key.clone(), groups.clone());
        groups
    }

    fn read_supertypes(&self, t: &TypeInfo) -> Supertypes {
        let mut out = Supertypes::default();
        if t.kind == Kind::Extension {
            out.groups[1].push(Step::Missing(t.name.clone()));
        }
        for (unit, i) in t.parts.iter().chain(&t.extensions) {
            let d = &unit.types[*i];
            let mut at = At::new(unit.clone(), d.outers.clone()).with(&d.params);
            at.pos = Some(d.start);
            let supers = d.supers.iter().enumerate().map(|(k, s)| (s, if k < d.superclasses { 1 } else { 2 }));
            for (written, g) in d.mixins.iter().map(|m| (m, 0)).chain(supers) {
                let found = self.lang.written(written).and_then(|w| self.lookup(&w.name, &at, false));
                let Some(s) = found else {
                    // an interface of PHP or Dart gives no body
                    if g != 2 || !self.lang.by_reference() && !self.lang.lexical_first() {
                        // beside others of its kind, it may have any member they have
                        let at = if g == 0 && !self.lang.by_reference() { out.groups[g].len() } else { 0 };
                        out.groups[g].insert(at, Step::Missing(written.clone()));
                    }
                    continue;
                };
                if s.key == t.key {
                    continue;
                }
                let g = if g == 1 && s.kind == Kind::Interface { 2 } else { g };
                if !out.known(g).any(|x| x.key == s.key) {
                    out.groups[g].push(Step::Type(s));
                }
            }
        }
        out
    }

    /// The type and its supertypes in the order a member is looked up, with the ones outside the repository.
    fn lineage(&self, t: &TypeInfo) -> Rc<Vec<Step>> {
        if let Some(known) = self.ws.lineages.borrow().get(&t.key) {
            return known.clone();
        }
        let mut out = Vec::new();
        let mut seen = HashSet::from([t.key.clone()]);
        // (step, depth-first): the last pushed is read first
        let mut stack = vec![Step::Type(Rc::new(TypeInfo { key: t.key.clone(), name: t.name.clone(), kind: t.kind, parts: t.parts.clone(), extensions: t.extensions.clone() }))];
        while let Some(step) = stack.pop() {
            if let Step::Type(s) = &step {
                let supers = self.supertypes(s);
                let mut next = Vec::new();
                for step in supers.groups.iter().flatten() {
                    if !matches!(step, Step::Type(x) if !seen.insert(x.key.clone())) {
                        next.push(step.clone());
                    }
                }
                next.reverse();
                stack.extend(next);
            }
            out.push(step);
        }
        let out = Rc::new(out);
        self.ws.lineages.borrow_mut().insert(t.key.clone(), out.clone());
        out
    }

    /// Every supertype of the type that has the name of a repository type is known: an outside one is below none of them.
    fn closed(&self, t: &TypeInfo) -> bool {
        self.lineage(t).iter().all(|s| !matches!(s, Step::Missing(w) if self.lang.written(w).is_none_or(|w| !self.ws.declared(last_segment(&w.name)).is_empty())))
    }

    /// Whether a type has a member with this name, whatever it takes: `None` when a supertype outside the repository may.
    fn declares(&self, t: &TypeInfo, name: &str) -> Option<bool> {
        for (k, step) in self.lineage(t).iter().enumerate() {
            match step {
                Step::Missing(written) if self.outside(written, name) => return None,
                Step::Missing(_) => {}
                Step::Type(s) => {
                    if self.ws.applied.get(&s.key).is_some_and(|a| a.changes(name, false) || a.includes) {
                        return None;
                    }
                    for (u, i) in s.parts.iter().chain(&s.extensions) {
                        let d = &u.types[*i];
                        if d.methods.iter().any(|m| !m.is_ctor && self.lang.same_name(&m.name, name) && (k == 0 || !self.hidden(m.vis, u))) {
                            return Some(true);
                        }
                        if d.dynamic {
                            return None;
                        }
                    }
                }
            }
        }
        Some(false)
    }

    /// The type a member call returns.
    fn returned(&self, t: &Rc<TypeInfo>, given: &[Option<Val>], name: &str, args: &Args<'a>, statics: bool, depth: usize) -> Option<Val> {
        let Found::One(unit, i, j) = self.find_member(t, name, args, statics) else { return None };
        let m = &unit.types[i].methods[j];
        // the type arguments belong to the members the type itself declares
        let own = t.parts.iter().chain(&t.extensions).any(|(u, k)| Rc::ptr_eq(u, &unit) && *k == i);
        let at = self.place(&unit, i, &m.params, if own { given } else { &[] });
        match &m.result {
            Some(written) => {
                let w = self.lang.written(written)?;
                // the receiver's own type (`static`, `Self`, `this.type`)
                if matches!(w.name.as_str(), "static" | "Self" | "$this") {
                    return Some(Val { ty: Ty::Instance(t.clone()), optional: w.optional, args: given.to_vec(), loose: false });
                }
                self.typed(&w, &at, depth + 1)
            }
            None => match m.value.as_ref()? {
                Init::Own(field) => self.field(t, given, field, depth + 1)?,
                // `new` in a method of the class: an object of the class it is called on
                Init::New(written) if written == "new" => self.built(Val::new(Ty::Instance(t.clone()))),
                value => self.init(value, &at, depth + 1),
            },
        }
    }

    /// The declared type of a field of a type or of its supertypes: `None` when no such field, `Some(None)` when its
    /// type is not written or a supertype outside the repository may declare it.
    fn field(&self, t: &TypeInfo, given: &[Option<Val>], name: &str, depth: usize) -> Option<Option<Val>> {
        if depth > MAX_DEPTH {
            self.cut.set(true);
            return Some(None);
        }
        if self.lang.names_call_self() {
            // Ruby: only the instance variables; an attribute is a method
            return if name.trim_start_matches("self.").starts_with('@') { self.instance_variable(t, name, depth) } else { None };
        }
        for (k, step) in self.lineage(t).iter().enumerate() {
            match step {
                Step::Missing(written) if self.outside(written, name) => return Some(None),
                Step::Missing(_) => {}
                Step::Type(s) => {
                    if let Some(v) = self.own_field(s, if k == 0 { given } else { &[] }, name, k == 0, depth) {
                        return Some(v);
                    }
                    // a method of that name comes first
                    if self.own_method(s, name) {
                        return None;
                    }
                }
            }
        }
        None
    }

    /// A supertype that is not found declares this member: its library is known to, or it is declared more than once in the
    /// repository, and one of the declarations does.
    fn outside(&self, written: &str, name: &str) -> bool {
        self.lang.may_declare(written, name) || self.lang.written(written).is_some_and(|w| self.ws.one_declares(&w.name, name, |a| self.lang.same_name(a, name)))
    }

    /// The written types of the properties of that name a type has, own and inherited.
    fn properties<'s>(&'s self, t: &TypeInfo, name: &'s str, statics: bool) -> impl Iterator<Item = Option<String>> + 's {
        let lineage = self.lineage(t);
        let found: Vec<Option<String>> = lineage.iter().filter_map(|s| if let Step::Type(s) = s { Some(s) } else { None })
            .flat_map(|s| s.parts.iter().chain(&s.extensions)).flat_map(|(u, i)| &u.types[*i].fields).filter(|f| f.name == name && f.is_static.is_none_or(|s| s == statics)).map(|f| f.ty.clone()).collect();
        found.into_iter()
    }

    fn own_method(&self, t: &TypeInfo, name: &str) -> bool {
        t.parts.iter().chain(t.extensions.iter().filter(|_| !self.lang.extensions_last())).any(|(u, i)| u.types[*i].methods.iter().any(|m| !m.accessor && !m.is_ctor && m.name == name))
    }

    /// Ruby: `@x` holds what every assignment of the class, of its ancestors and of its descendants gives it.
    fn instance_variable(&self, t: &TypeInfo, name: &str, depth: usize) -> Option<Option<Val>> {
        let mut found: Vec<Option<Val>> = Vec::new();
        for (unit, i) in self.lineage(t).iter().flat_map(|s| if let Step::Type(s) = s { s.parts.clone() } else { Vec::new() }).chain(self.ws.descendants(t)) {
            let d = &unit.types[i];
            for f in d.fields.iter().filter(|f| f.name == name || f.name == "@*") {
                let at = self.place(&unit, i, &[], &[]);
                found.push(match &f.init {
                    // `@x ||= new` in a method of the class itself
                    Some(Init::New(w)) if w == "new" => self.type_of_decl(&unit, i).and_then(|t| self.built(Val::new(Ty::Instance(t)))),
                    Some(init) => self.init(init, &at, depth + 1),
                    None => None,
                });
            }
        }
        let first = found.first()?.clone();
        let same = first.is_some() && found.iter().all(|v| same_type(v.as_ref(), first.as_ref())) && !self.ws.written_by_name(name.trim_start_matches("self."));
        Some(first.filter(|_| same))
    }

    fn own_field(&self, t: &TypeInfo, given: &[Option<Val>], name: &str, own: bool, depth: usize) -> Option<Option<Val>> {
        let mut found: Vec<Option<Val>> = Vec::new();
        for (unit, i) in t.parts.iter().chain(&t.extensions) {
            let d = &unit.types[*i];
            for f in d.fields.iter().filter(|f| f.name == name && (own || !self.hidden(f.vis, unit))) {
                let at = self.place(unit, *i, &[], given);
                found.push(match (&f.ty, &f.init) {
                    (Some(ty), _) => self.typed_text(ty, &at, depth + 1),
                    // PHP: a property without a type, that a function or a trait may write
                    (None, Some(Init::Passed(callee))) if callee.is_empty() || self.ws.by_reference.contains(callee) => None,
                    (None, Some(Init::Passed(_))) => continue,
                    (None, Some(init)) => self.init(init, &at, depth + 1).filter(|_| !self.written_by_trait(unit, *i, name)),
                    (None, None) => None,
                });
            }
        }
        // a field assigned in several places keeps its type only when they all agree
        let first = found.first()?.clone();
        let same = first.is_some() && found.iter().all(|v| same_type(v.as_ref(), first.as_ref()));
        Some(first.filter(|_| same))
    }

    /// PHP: a trait the class uses may write this property of it.
    fn written_by_trait(&self, unit: &Rc<Unit>, i: usize, name: &str) -> bool {
        let mut stack: Vec<(Rc<Unit>, usize)> = vec![(unit.clone(), i)];
        let mut seen = HashSet::new();
        while let Some((u, k)) = stack.pop() {
            let d = &u.types[k];
            let at = At::new(u.clone(), d.outers.clone());
            for m in &d.mixins {
                let Some(t) = self.lookup(m, &at, false) else {
                    if self.outside(m, name) {
                        return true;
                    }
                    continue;
                };
                for (v, l) in t.parts.iter().filter(|_| seen.insert(t.key.clone())) {
                    if v.types[*l].writes.iter().any(|w| w == name || w == "*") {
                        return true;
                    }
                    stack.push((v.clone(), *l));
                }
            }
        }
        false
    }

    /// The binding of a name in a function whose locals are its own, computed once.
    fn function_bind(&self, function: Node<'a>, name: &str) -> Option<How<'a>> {
        if let Some(known) = self.functions.borrow().get(&function.id()) {
            return known.get(name).cloned();
        }
        let binds: HashMap<String, How<'a>> = self.lang.function_binds(function, self.src)?.into_iter().map(|b| (b.name, b.how)).collect();
        let how = binds.get(name).cloned();
        self.functions.borrow_mut().insert(function.id(), binds);
        how
    }

    fn global(&self, root: Node<'a>, name: &str) -> Option<How<'a>> {
        self.globals.get_or_init(|| self.lang.binds(root, root, self.src).into_iter().map(|b| (b.name, b.how)).collect()).get(name).cloned()
    }

    /// The names a node binds for a child; the last ones read are kept, the sites come in order.
    fn binds(&self, parent: Node<'a>, child: Node<'a>) -> Rc<Vec<Bind<'a>>> {
        if let Some((of, known)) = self.bindings.borrow().get(&parent.id()) {
            if *of == child.id() {
                return known.clone();
            }
        }
        let binds = Rc::new(self.lang.binds(parent, child, self.src));
        self.bindings.borrow_mut().insert(parent.id(), (child.id(), binds.clone()));
        binds
    }

    /// The function around a node whose locals are its own.
    fn function_around(&self, node: Node<'a>) -> Node<'a> {
        let mut top = node;
        while let Some(p) = self.parent(top) {
            top = p;
            if self.lang.closed_scope(top) {
                break;
            }
        }
        top
    }

    /// Something in the function may write the variable by another way than an assignment before `at` runs.
    fn rewritten(&self, name: &str, at: Node<'a>, value: Option<Node<'a>>) -> bool {
        if !self.lang.by_reference() && !self.lang.names_call_self() {
            return false;
        }
        let function = self.function_around(at);
        let known = self.rewritten.borrow().get(&function.id()).cloned();
        let list = known.unwrap_or_else(|| {
            let list = Rc::new(self.lang.rewrites(function, self.src));
            self.rewritten.borrow_mut().insert(function.id(), list.clone());
            list
        });
        let called = || self.parent(at).and_then(|p| p.child_by_field_name("method")).map(|m| text(m, self.src));
        list.iter().any(|r| r.variable.as_deref().is_none_or(|v| v == name) && (r.only.is_empty() || called().is_some_and(|c| r.only.iter().any(|o| o == c))) && match (&r.callee, r.once) {
            (None, Some(place)) => r.from < at.start_byte() && !value.is_some_and(|v| v.start_byte() > r.from && !(v.start_byte() < place && place < at.start_byte())),
            (None, None) => true,
            (Some(callee), _) => r.from < at.start_byte() && (callee.is_empty() || self.ws.by_reference.contains(callee)),
        })
    }

    /// A collection built by a literal keeps the type of its elements: no use of the variable in the function may add
    /// another one.
    fn keeps_elements(&self, name: &str, at: Node<'a>) -> bool {
        let function = self.function_around(at);
        let key = (function.id(), name.to_owned());
        if let Some(known) = self.kept.borrow().get(&key) {
            return *known;
        }
        let mut stack = vec![function];
        let mut keeps = true;
        while let Some(n) = stack.pop() {
            if text(n, self.src) == name && self.lang.keeps_elements(n, self.src) == Some(false) {
                keeps = false;
                break;
            }
            stack.extend(named_children(n));
        }
        self.kept.borrow_mut().insert(key, keeps);
        keeps
    }

    /// The operators written as members of a class of the repository. The parsers report no site for an operator (almost
    /// all are of the language): only the ones proven here give an edge.
    fn operators(&self, root: Node<'a>, edges: &mut Vec<(NodeId, NodeId, PropertyMap)>) {
        let mut stack = vec![root];
        while let Some(n) = stack.pop() {
            stack.extend(named_children(n));
            let Ex::Operator(_, name, _) = self.lang.expr(n, self.src) else { continue };
            if !self.ws.operators.contains(&name) {
                continue;
            }
            let Some(Decision::Edge(target, flow)) = self.decide(n, &name) else { continue };
            let Some(caller) = self.caller(n) else { continue };
            let (from, to) = (n.start_position(), n.end_position());
            let site = serde_json::json!({"callSiteId": format!("{}:{}:{}:operator", self.unit.path, from.row + 1, n.start_byte()), "callee": name, "rawCallee": name, "kind": "operator",
                "line": from.row + 1, "column": from.column, "endLine": to.row + 1, "startByte": n.start_byte(), "endByte": n.end_byte(), "isDirect": true, "resolutionStatus": "unresolved", "reason": "operator"});
            let id = site_id(&site, &self.unit.path, caller, 0);
            edges.push((caller, target, edge_props(&site, &id, flow)));
        }
    }

    /// What a name written without a receiver stands for: the scopes, the types around with what they inherit, the file,
    /// from the inside out.
    fn named(&self, name: &str, at: Node<'a>, depth: usize) -> Option<Named> {
        if self.rewritten(name, at, None) && self.rewritten(name, at, self.given(name, at)) {
            return Some(Named::Unknown);
        }
        let mut child = at;
        // Dart: the types around, for the names nothing else declares
        let mut later: Vec<Rc<TypeInfo>> = Vec::new();
        while let Some(parent) = self.parent(child) {
            if self.parent(parent).is_none() {
                if let Some(how) = self.global(parent, name).or_else(|| self.function_bind(parent, name)) {
                    return Some(self.bound_to(name, &how, at, depth));
                }
                break;
            }
            if let Some(b) = self.binds(parent, child).iter().rev().find(|b| b.name == name) {
                return Some(self.bound_to(name, &b.how, at, depth));
            }
            if let Some(how) = self.function_bind(parent, name) {
                return Some(self.bound_to(name, &how, at, depth));
            }
            if self.lang.hides(parent, name, self.src) {
                return Some(Named::Unknown);
            }
            if self.lang.type_node(parent, self.src) && self.lang.inside(child) && self.lang.implicit_member() {
                let Some(t) = self.declared_at(parent).and_then(|i| self.type_of_decl(&self.unit, i)) else { return Some(Named::Unknown) };
                if self.lang.lexical_first() {
                    if let Some(v) = self.own_field(&t, &[], name, true, depth + 1) {
                        return Some(Named::Value(v));
                    }
                    if self.own_method(&t, name) {
                        return Some(Named::Method(t));
                    }
                    later.push(t);
                } else if let Some(found) = self.member_named(&t, name, depth) {
                    return Some(found);
                }
            }
            if self.lang.closed_scope(parent) {
                if self.lang.by_reference() {
                    // a variable nothing gives a value
                    return Some(Named::Unknown);
                }
                // the names of the file (globals) stay visible
                let mut root = parent;
                while let Some(p) = self.parent(root) {
                    root = p;
                }
                return self.global(root, name).map(|how| self.bound_to(name, &how, at, depth));
            }
            child = parent;
        }
        if later.is_empty() || self.free_function(name, at).is_some() || self.foreign_global(name, at, depth).is_some() || self.lookup(name, &self.at(at), false).is_some() {
            return None;
        }
        later.iter().find_map(|t| self.member_named(t, name, depth))
    }

    fn bound_to(&self, name: &str, how: &How<'a>, at: Node<'a>, depth: usize) -> Named {
        if let How::Function(line, takes) = how {
            return Named::Function(*line, *takes);
        }
        if !self.lang.reaches(how, at, self.src) {
            return Named::Unknown;
        }
        let v = self.value(how, depth + 1);
        // a literal says what the collection holds then, not now
        let literal = !matches!(how, How::Typed(..)) && matches!(&v, Some(Val { ty: Ty::Library(..), .. })) && self.lang.keeps_elements(at, self.src).is_some();
        Named::Value(v.filter(|_| !literal || self.keeps_elements(name, at)))
    }

    /// The member of a type, own or inherited, that a name stands for inside it.
    fn member_named(&self, t: &Rc<TypeInfo>, name: &str, depth: usize) -> Option<Named> {
        if let Some(v) = self.field(t, &[], name, depth + 1) {
            return Some(Named::Value(v));
        }
        match self.declares(t, name) {
            Some(true) => Some(Named::Method(t.clone())),
            Some(false) => None,
            None => Some(Named::Unknown),
        }
    }

    /// The value of a name written without a receiver, when it is one.
    fn bound(&self, name: &str, at: Node<'a>, depth: usize) -> Option<Option<Val>> {
        match self.named(name, at, depth)? {
            Named::Value(v) => Some(v),
            Named::Unknown | Named::Function(..) => Some(None),
            Named::Method(_) => None,
        }
    }

    /// The method of a type around that a call without a receiver runs: static or not.
    fn own_call(&self, t: &TypeInfo, name: &str, args: &Args<'a>, node: Node<'a>) -> (Found, bool) {
        let orders: &[bool] = if self.lang.static_context(node, self.src) { &[true] } else { &[false, true] };
        for statics in orders.iter().copied() {
            match self.find_member(t, name, args, statics) {
                Found::None => {}
                found => return (found, statics),
            }
        }
        (Found::None, false)
    }

    /// the functions and methods named as values: a name or a member that is no part of a longer
    /// expression, no callee and no declaration, or a form of the language for it. No site is kept for the others.
    fn function_values(&self, root: Node<'a>, edges: &mut Vec<(NodeId, NodeId, PropertyMap)>) -> Vec<(NodeId, usize, usize, String)> {
        let mut out = Vec::new();
        let mut stack = vec![root];
        while let Some(n) = stack.pop() {
            stack.extend(named_children(n));
            let Some(call) = self.lang.function_value(n, self.src) else { continue };
            // most names are values: only one some function has is looked up
            if !self.ws.by_function.contains_key(last_segment(&call.name)) && !self.ws.full_names.contains_key(&call.name.to_ascii_lowercase()) {
                continue;
            }
            self.viewer.replace(self.enclosing(n));
            self.rebound.set(self.in_rebound_closure(n));
            let target = match (&call.receiver, if call.receiver.is_none() && !call.name.starts_with('\\') { self.named(&call.name, n, 0) } else { None }) {
                // a local function without parameters is evaluated, not named
                (None, Some(Named::Function(line, takes))) => (takes || !self.lang.naming_calls()).then(|| self.ws.node(&self.unit.path, &call.name, (line, line), true)).flatten(),
                (None, Some(Named::Value(_) | Named::Unknown)) => None,
                (None, Some(Named::Method(t))) => self.member_target(&t, n, &call.name),
                _ => self.value_target(n, &call),
            };
            let (Some(target), Some(caller)) = (target, self.caller(n)) else { continue };
            let (from, to) = (n.start_position(), n.end_position());
            let id = format!("{}:{}:{}{}", self.unit.path, from.row + 1, n.start_byte(), crate::watcher::function_values::SUFFIX);
            let site = serde_json::json!({"callSiteId": id, "callee": call.name, "rawCallee": call.name, "kind": "reference",
                "line": from.row + 1, "column": from.column, "endLine": to.row + 1, "startByte": n.start_byte(), "endByte": n.end_byte()});
            edges.push((caller, target, edge_props(&site, &id, "function_value")));
            out.push((caller, n.start_byte(), n.end_byte(), call.name));
        }
        out
    }

    /// The node of a function a name stands for; one that takes no arguments is read, not named.
    fn named_node(&self, unit: &Unit, m: &Method) -> Option<NodeId> {
        match m.arity {
            Some((_, most)) if (most > 0 || !self.lang.naming_calls()) && !m.accessor => self.ws.node(&unit.path, &m.name, (m.line, m.name_line), true),
            _ => None,
        }
    }

    /// The only method of that name a type around has.
    fn member_target(&self, t: &TypeInfo, node: Node<'a>, name: &str) -> Option<NodeId> {
        let (Found::One(u, i, j), _) = self.own_call(t, name, &Args { any: true, ..Args::default() }, node) else { return None };
        self.named_node(&u, &u.types[i].methods[j])
    }

    /// The only function with that name where a call would look for it; several overloads name no function, and a member
    /// that takes no arguments is read, not named.
    fn value_target(&self, node: Node<'a>, call: &Call<'a>) -> Option<NodeId> {
        let args = Args { any: true, ..Args::default() };
        if let (None, Some([only])) = (&call.receiver, self.ws.full_names.get(&call.name.to_ascii_lowercase()).map(Vec::as_slice)) {
            return Some(*only);
        }
        // the name of a member is its property first, where a method is not written as text
        let property = |t: &TypeInfo, statics: bool| !self.lang.dynamic() && self.properties(t, &call.name, statics).next().is_some();
        let found = match &call.receiver {
            None => {
                if let Some((u, k)) = self.free_function(&call.name, node) {
                    return self.named_node(&u, &u.functions[k]);
                }
                // `import a.T.f`
                let mut owners = self.unit.imports.iter().filter(|i| !i.wildcard).filter_map(|i| {
                    let (owner, last) = i.path.rsplit_once('.')?;
                    (i.alias.as_deref().unwrap_or(last) == call.name).then(|| (owner.to_owned(), last.to_owned()))
                });
                let (owner, member) = owners.next().filter(|_| owners.next().is_none())?;
                let Some(Val { ty: Ty::Static(t), .. }) = self.static_type(&owner, node) else { return None };
                if property(&t, true) {
                    return None;
                }
                self.find_member(&t, &member, &args, true)
            }
            Some(receiver) => match self.receiver(node, receiver, 0) {
                Some(Val { ty: Ty::Static(t), .. }) if property(&t, true) => return None,
                Some(Val { ty: Ty::Instance(t), .. }) if property(&t, false) => return None,
                Some(Val { ty: Ty::Static(t), .. }) => self.find_member(&t, &call.name, &args, true),
                // the object may be of a subclass that redefines the method
                Some(Val { ty: Ty::Instance(t), loose, .. }) if self.lang.closed_self() && (loose || matches!(receiver, Receiver::This)) && self.redefined(&t, &call.name) => return None,
                Some(Val { ty: Ty::Instance(t), .. }) => self.find_member(&t, &call.name, &args, false),
                Some(_) => return None,
                None => {
                    let Some(Decision::Edge(id, _)) = self.module_function(node, call) else { return None };
                    return Some(id);
                }
            },
        };
        let Found::One(u, i, j) = found else { return None };
        if !self.reachable(&u, i, j, call.receiver.as_ref()) {
            return None;
        }
        self.named_node(&u, &u.types[i].methods[j])
    }

    /// The method or function around a node, else its file.
    fn caller(&self, node: Node<'a>) -> Option<NodeId> {
        // Dart: the name stands in the signature of the declaration
        let named = |p: Node<'a>| {
            let mut d = p;
            for _ in 0..4 {
                if let Some(name) = d.child_by_field_name("name") {
                    return Some(name);
                }
                d = d.child_by_field_name("signature").or_else(|| d.named_child(0).filter(|c| c.kind().ends_with("signature")))?;
            }
            None
        };
        let mut n = node;
        while let Some(p) = self.parent(n) {
            for m in self.by_line.get(&line(p)).into_iter().flatten().map(|(i, j)| i.map_or_else(|| &self.unit.functions[*j], |i| &self.unit.types[i].methods[*j])) {
                if named(p).is_some_and(|x| line(x) == m.name_line && text(x, self.src) == m.name) {
                    if let Some(id) = self.ws.node(&self.unit.path, &m.name, (m.line, m.name_line), true) {
                        return Some(id);
                    }
                }
            }
            n = p;
        }
        self.ws.file_nodes.get(&self.unit.path).copied()
    }

    fn value(&self, how: &How<'a>, depth: usize) -> Option<Val> {
        let part = |v: Val, i: usize| match v {
            Val { ty: Ty::Library(name, args), optional: false, .. } if name == TUPLE || name == ENTRY => args.get(i)?.clone(),
            _ => None,
        };
        match how {
            // Ruby: `when T`: an object of `T` or of a class below it
            How::Typed(written, node) => self.typed_text(written, &self.at(*node), depth).map(|v| Val { loose: self.lang.names_call_self(), ..v }),
            How::Init(node) => self.type_of(*node, depth),
            How::Unwrapped(node) => self.type_of(*node, depth).map(|v| Val { optional: false, ..v }),
            How::Element(node) => self.element(self.type_of(*node, depth)?),
            // `(a, b) = (e, f)`: each name takes the value at its place
            How::Component(node, i, false) if matches!(self.lang.expr(*node, self.src), Ex::Tuple(_) | Ex::List(..)) => match self.lang.expr(*node, self.src) {
                Ex::Tuple(values) | Ex::List(_, values) => self.type_of(*values.get(*i)?, depth),
                _ => None,
            },
            How::Component(node, i, each) => {
                let v = self.type_of(*node, depth)?;
                part(if *each { self.element(v)? } else { v }, *i)
            }
            How::Parameter(lambda, i) => self.closure_parameter(*lambda, *i, depth),
            How::Opaque | How::Function(..) => None,
        }
    }

    /// What iterating a value gives: the element of a sequence, the entry of a map.
    fn element(&self, v: Val) -> Option<Val> {
        match v {
            Val { ty: Ty::Library(name, args), optional: false, .. } => match self.lang.element(&name) {
                Some(i) => args.get(i)?.clone(),
                None if args.len() == 2 && name != TUPLE && name != ENTRY => Some(Val::new(Ty::Library(ENTRY.to_owned(), args))),
                None => None,
            },
            _ => None,
        }
    }

    /// The untyped parameter of a closure given to a method of a library collection: its element.
    fn closure_parameter(&self, lambda: Node<'a>, i: usize, depth: usize) -> Option<Val> {
        let mut n = lambda;
        for _ in 0..6 {
            n = self.parent(n)?;
            let (receiver, name) = match self.lang.expr(n, self.src) {
                Ex::Call(Call { receiver: Some(Receiver::Node(r)), name, .. }) if n.start_byte() != lambda.start_byte() => (r, name),
                // Dart: `(n) => n.m() + 1`: the grammar gives the operators and the members of the body the whole closure
                _ if self.lang.lexical_first() && n.start_byte() == lambda.start_byte() => continue,
                // the argument list, and nothing else, between the closure and the call that takes it
                Ex::Other | Ex::Same(_) if self.lang.carries(n) => continue,
                _ => return None,
            };
            if receiver.start_byte() <= lambda.start_byte() && lambda.end_byte() <= receiver.end_byte() {
                return None;
            }
            let v = self.type_of(receiver, depth + 1)?;
            let Ty::Library(ty, args) = &v.ty else { return None };
            if !self.lang.item_closure(ty, &name) {
                return None;
            }
            return match (self.lang.element(ty), i) {
                (Some(e), 0) => args.get(e)?.clone(),
                // the entry of a map, or its key and its value
                (None, 0) if args.len() == 2 && self.lang.closure_arity(lambda, self.src) == 1 => Some(Val::new(Ty::Library(ENTRY.to_owned(), args.clone()))),
                (None, i) if args.len() == 2 => args.get(i)?.clone(),
                _ => None,
            };
        }
        None
    }

    /// The one type several values have; an empty value makes it optional.
    fn agreed(&self, values: &[Node<'a>], depth: usize) -> Option<Val> {
        let mut found: Option<Val> = None;
        let mut empty = false;
        for v in values {
            if matches!(self.lang.expr(*v, self.src), Ex::Nil) {
                empty = true;
                continue;
            }
            if self.lang.diverges(*v, self.src) {
                continue;
            }
            let v = self.type_of(*v, depth + 1)?;
            match &mut found {
                Some(f) if same_type(Some(f), Some(&v)) => {
                    f.optional &= v.optional;
                    f.loose |= v.loose;
                }
                Some(_) => return None,
                None => found = Some(v),
            }
        }
        found.map(|f| Val { optional: f.optional || empty, ..f })
    }

    /// The type of a value or of the one given in its place: the same, or the one the other is below.
    fn joined(&self, v: Val, other: Option<&Node<'a>>, depth: usize) -> Option<Val> {
        let node = *other?;
        if self.lang.diverges(node, self.src) || matches!(self.lang.expr(node, self.src), Ex::Nil) {
            return Some(v);
        }
        let w = self.type_of(node, depth + 1)?;
        self.common(v, w)
    }

    fn common(&self, v: Val, w: Val) -> Option<Val> {
        if same_type(Some(&v), Some(&w)) {
            return Some(v);
        }
        match (&v.ty, &w.ty) {
            (Ty::Instance(a), Ty::Instance(b)) if self.below(a, b) => Some(w),
            (Ty::Instance(a), Ty::Instance(b)) if self.below(b, a) => Some(v),
            (Ty::Library(a, p), Ty::Library(b, q)) if a == b && p.len() == 1 && q.len() == 1 => {
                let inner = self.common(p[0].clone()?, q[0].clone()?)?;
                Some(Val { ty: Ty::Library(a.clone(), vec![Some(inner)]), ..v })
            }
            _ => None,
        }
    }

    /// The value that comes just before one in a chain: its receiver, or what the variable was given.
    fn link_before(&self, node: Node<'a>) -> Option<Node<'a>> {
        match self.lang.expr(node, self.src) {
            Ex::Same(n) | Ex::Unwrap(n) | Ex::Await(n) | Ex::Index(n) | Ex::Field(n, _) | Ex::Apply(n, _) | Ex::Operator(n, ..) => Some(n),
            Ex::Call(Call { receiver: Some(Receiver::Node(n)), .. }) => Some(n),
            Ex::Name(name) => self.given(&name, node),
            _ => None,
        }
    }

    /// The value a local was given last, before this place.
    fn given(&self, name: &str, at: Node<'a>) -> Option<Node<'a>> {
        let mut child = at;
        while let Some(parent) = self.parent(child).filter(|p| !self.lang.closed_scope(*p) && !self.lang.type_node(*p, self.src)) {
            if let Some(b) = self.binds(parent, child).iter().rev().find(|b| b.name == name) {
                return if let How::Init(value) = b.how { Some(value) } else { None };
            }
            child = parent;
        }
        None
    }

    /// The type of an expression. A value is kept by node: a long chain is read once, from its first call.
    fn type_of(&self, node: Node<'a>, depth: usize) -> Option<Val> {
        // parentheses and the like, however many
        let mut node = node;
        while let Ex::Same(inner) = self.lang.expr(node, self.src) {
            node = inner;
        }
        if let Some(known) = self.values.borrow().get(&node.id()) {
            return known.clone();
        }
        // values that wait for one another without end, as those of a thousand functions each calling the next: not known.
        // The answer is kept, or every value on the way would be asked for again
        if self.active.borrow().len() > MAX_WAITING {
            self.values.borrow_mut().insert(node.id(), None);
            return None;
        }
        // a long chain is read from its start, however many links it has
        let mut links: Vec<Node<'a>> = Vec::new();
        let mut met = HashSet::new();
        let mut n = node;
        while let Some(before) = self.link_before(n).filter(|b| !self.values.borrow().contains_key(&b.id()) && met.insert(b.id())) {
            links.push(before);
            n = before;
        }
        if links.len() >= MAX_DEPTH / 2 {
            while let Some(link) = links.pop() {
                self.type_of(link, depth);
            }
        }
        if depth > MAX_DEPTH || !self.active.borrow_mut().insert(node.id()) {
            self.cut.set(true);
            return None;
        }
        let before = self.cut.replace(false);
        let value = self.evaluate(node, depth);
        self.active.borrow_mut().remove(&node.id());
        if !self.cut.get() {
            self.values.borrow_mut().insert(node.id(), value.clone());
        }
        self.cut.set(before || self.cut.get());
        value
    }

    fn evaluate(&self, node: Node<'a>, depth: usize) -> Option<Val> {
        match self.lang.expr(node, self.src) {
            Ex::This => self.this(node),
            Ex::Super => None,
            Ex::Name(name) => match self.named(&name, node, depth) {
                Some(Named::Value(v)) => v,
                Some(Named::Unknown) => None,
                // a function without parameters is evaluated by its name
                Some(Named::Method(t)) if self.lang.naming_calls() => {
                    let args = Args::default();
                    let (Found::One(..), statics) = self.own_call(&t, &name, &args, node) else { return None };
                    self.returned(&t, &[], &name, &args, statics, depth)
                }
                Some(Named::Method(_) | Named::Function(..)) => None,
                None if self.lang.names_call_self() => self.self_call(node, &name, &Args::default(), depth),
                None => self.static_type(&name, node).or_else(|| self.foreign_global(&name, node, depth)),
            },
            Ex::Type(name) => self.static_type(&name, node),
            Ex::OwnField(name) if self.lang.static_context(node, self.src) => self.field(&*self.enclosing(node)?, &[], &format!("self.{name}"), depth + 1)?,
            Ex::OwnField(name) => self.field(&*self.enclosing(node)?, &[], &name, depth + 1)?,
            Ex::Cast(written) => self.typed_text(&written, &self.at(node), depth + 1),
            Ex::New(written, _) => match self.anonymous_type(node) {
                Some(t) => Some(Val::new(Ty::Instance(t))),
                None => self.typed_text(&written, &self.at(node), depth + 1),
            },
            Ex::Same(inner) => self.type_of(inner, depth + 1),
            Ex::Unwrap(inner) => self.type_of(inner, depth + 1).map(|v| Val { optional: false, ..v }),
            Ex::Await(inner) => {
                let v = self.type_of(inner, depth + 1)?;
                match &v.ty {
                    Ty::Library(name, args) if matches!(name.as_str(), "Future" | "FutureOr") => args.first()?.clone(),
                    _ => Some(v),
                }
            }
            Ex::StaticField(ty, name) => match self.static_type(&ty, node)?.ty {
                Ty::Static(t) => self.field(&t, &[], &name, depth + 1)?,
                _ => None,
            },
            Ex::Index(inner) => self.applied(&self.type_of(inner, depth + 1)?, true, &Args::count(1), depth),
            Ex::Apply(inner, args) => self.applied(&self.type_of(inner, depth + 1)?, false, &args, depth),
            Ex::Operator(left, name, args) => {
                let v = self.type_of(left, depth + 1)?;
                match &v.ty {
                    // Swift: a static member that takes both operands
                    Ty::Instance(t) if args.nodes.len() == 2 => self.returned(t, &v.args, &name, &args, true, depth),
                    Ty::Instance(t) => self.returned(t, &v.args, &name, &args, false, depth),
                    _ => None,
                }
            }
            Ex::Implicit(closure, i) => self.closure_parameter(closure, i, depth),
            Ex::Either(values) => self.agreed(&values, depth),
            Ex::Tuple(values) => Some(Val::new(Ty::Library(TUPLE.to_owned(), values.iter().map(|v| self.type_of(*v, depth + 1)).collect()))),
            Ex::List(name, values) => {
                let element = self.agreed(&values, depth)?;
                // a collection in a collection may be changed through any name that holds it
                if matches!(element.ty, Ty::Library(..)) && self.lang.dynamic() {
                    return None;
                }
                Some(Val::new(Ty::Library(name.to_owned(), vec![Some(element)])))
            }
            Ex::Field(receiver, name) => {
                let Some(v) = self.type_of(receiver, depth + 1) else { return self.qualified_type(node) };
                // `_root_.os.watch`: a package object and a package have one name
                self.member_value(node, &v, &name, &Args::default(), depth).or_else(|| if matches!(v.ty, Ty::Static(_)) { self.qualified_type(node) } else { None })
            }
            Ex::Call(call) => self.type_of_call(node, &call, depth),
            Ex::Delegate(..) | Ex::Nil | Ex::Other => None,
        }
    }

    /// The type of `new T { … }`: a class of its own, below `T`.
    fn anonymous_type(&self, node: Node<'a>) -> Option<Rc<TypeInfo>> {
        let body = named_children(node).into_iter().find(|c| !self.lang.type_kinds().contains(&c.kind()) && self.lang.type_node(*c, self.src))?;
        self.type_of_decl(&self.unit, self.declared_at(body)?)
    }

    /// The value of `v(…)` or `v[i]`.
    fn applied(&self, v: &Val, index: bool, args: &Args<'a>, depth: usize) -> Option<Val> {
        match &v.ty {
            Ty::Library(name, targs) if !v.optional => {
                let LibraryResult::Arg(i, optional) = self.lang.indexed(name)? else { return None };
                let inner = targs.get(i)?.clone()?;
                Some(Val { optional: optional || inner.optional, ..inner })
            }
            Ty::Instance(t) => self.returned(t, &v.args, self.lang.call_operator(index)?, args, false, depth),
            _ => None,
        }
    }

    /// The value of `v.name` or `v.name(…)`.
    fn member_value(&self, node: Node<'a>, v: &Val, name: &str, args: &Args<'a>, depth: usize) -> Option<Val> {
        match &v.ty {
            Ty::Library(ty, targs) => match self.lang.library(ty, name)? {
                LibraryResult::Arg(i, optional) => {
                    let inner = targs.get(i)?.clone()?;
                    Some(Val { optional: optional || inner.optional, ..inner })
                }
                LibraryResult::Same => Some(v.clone()),
                LibraryResult::ArgOr(i) => self.joined(targs.get(i)?.clone()?, args.nodes.first(), depth),
                LibraryResult::SameOr => self.joined(v.clone(), args.nodes.first(), depth),
            },
            Ty::Instance(t) => {
                if args.count.is_none() || !self.lang.overloads() {
                    if let Some(found) = self.field(t, &v.args, name, depth + 1) {
                        // PHP: `$o->f()` is a method whatever properties there are
                        if args.count.is_none() || !self.lang.by_reference() {
                            return found;
                        }
                    }
                }
                if args.count.is_none() && self.lang.by_reference() || v.loose && self.redefined(t, name) {
                    return None;
                }
                let Found::One(u, i, j) = self.find_member(t, name, args, false) else { return None };
                self.reachable(&u, i, j, self.receiver_of(node).as_ref()).then(|| self.returned(t, &v.args, name, args, false, depth))?
            }
            Ty::Static(t) => {
                if args.count.is_none() {
                    if let Some(found) = self.field(t, &[], name, depth + 1) {
                        return found;
                    }
                }
                self.returned(t, &[], name, args, true, depth)
            }
        }
    }

    fn receiver_of(&self, node: Node<'a>) -> Option<Receiver<'a>> {
        match self.lang.expr(node, self.src) {
            Ex::Call(call) => call.receiver,
            Ex::Field(r, _) => Some(Receiver::Node(r)),
            _ => None,
        }
    }

    /// PHP and Ruby: the code around may call this method on this receiver; else something else runs (`__call`,
    /// `method_missing`).
    fn in_rebound_closure(&self, node: Node<'a>) -> bool {
        let mut n = node;
        while let Some(p) = self.parent(n).filter(|p| self.lang.by_reference() && !self.lang.closed_scope(*p)) {
            if self.lang.rebinds_self(p, self.src, self.ws) {
                return true;
            }
            n = p;
        }
        false
    }

    fn reachable(&self, unit: &Rc<Unit>, i: usize, j: usize, receiver: Option<&Receiver<'a>>) -> bool {
        let vis = unit.types[i].methods[j].vis;
        if !self.lang.dynamic() || matches!(vis, Vis::Public | Vis::File) || self.rebound.get() {
            return true;
        }
        if self.lang.names_call_self() {
            return match receiver {
                None | Some(Receiver::This | Receiver::Super) => true,
                Some(Receiver::Node(r)) => matches!(self.lang.expr(*r, self.src), Ex::This) || vis == Vis::Protected,
                Some(Receiver::Type(_)) => false,
            };
        }
        let (Some(viewer), Some(owner)) = (self.viewer.borrow().clone(), self.type_of_decl(unit, i)) else { return false };
        viewer.key == owner.key || vis == Vis::Protected && (self.below(&viewer, &owner) || self.below(&owner, &viewer))
            // a trait is a part of the class that uses it
            || matches!(receiver, Some(Receiver::This | Receiver::Type(_))) && self.below(&viewer, &owner)
            || matches!(receiver, Some(Receiver::Node(r)) if matches!(self.lang.expr(*r, self.src), Ex::This)) && self.below(&viewer, &owner)
    }

    fn type_of_call(&self, node: Node<'a>, call: &Call<'a>, depth: usize) -> Option<Val> {
        match &call.receiver {
            None => {
                // `List(a, b)`
                if self.lang.builds_library(&call.name) {
                    let at = self.at(node);
                    if self.lang.standard(self.ws, &call.name, &at) && !matches!(self.named(&call.name, node, depth), Some(Named::Value(_) | Named::Method(_) | Named::Function(..))) {
                        let element = if call.args.nodes.is_empty() { None } else { self.agreed(&call.args.nodes, depth) };
                        return Some(Val::new(Ty::Library(call.name.clone(), vec![element])));
                    }
                }
                match self.named(&call.name, node, depth) {
                    // `x(…)` on a value
                    Some(Named::Value(v)) => return self.applied(&v?, false, &call.args, depth),
                    Some(Named::Unknown | Named::Function(..)) => return None,
                    Some(Named::Method(t)) => {
                        let (Found::One(..), statics) = self.own_call(&t, &call.name, &call.args, node) else { return None };
                        return self.returned(&t, &[], &call.name, &call.args, statics, depth);
                    }
                    None => {}
                }
                if self.lang.names_call_self() {
                    return self.self_call(node, &call.name, &call.args, depth);
                }
                if self.lang.call_constructs() {
                    let at = self.at(node);
                    if self.lookup(&call.name, &at, false).is_some() || self.lookup(&call.name, &at, true).is_some() {
                        return self.constructed(&call.name, &at, &call.args, depth);
                    }
                }
                // a free function of the file, else of the files it sees, declared once
                let (unit, k) = self.free_function(&call.name, node)?;
                let m = &unit.functions[k];
                self.typed_text(m.result.as_deref()?, &At::new(unit.clone(), Vec::new()).with(&m.params), depth + 1)
            }
            Some(receiver) => {
                let Some(v) = self.receiver(node, receiver, depth) else {
                    // `prefix.T(…)`
                    let t = self.qualified_construction(node, call)?;
                    return Some(Val::new(Ty::Instance(t)));
                };
                if let (Ty::Static(t), true) = (&v.ty, self.constructs(&call.name)) {
                    if self.lang.names_call_self() && self.built(Val::new(Ty::Instance(t.clone()))).is_none() {
                        return self.returned(t, &[], &call.name, &call.args, true, depth);
                    }
                    return Some(Val::new(Ty::Instance(t.clone())));
                }
                if let Ty::Static(t) = &v.ty {
                    // a named constructor
                    if own_constructor(t, &call.name) {
                        return Some(Val::new(Ty::Instance(t.clone())));
                    }
                }
                self.member_value(node, &v, &call.name, &call.args, depth)
            }
        }
    }

    /// `p.T(…)`: a construction through an import prefix or a module name.
    fn qualified_construction(&self, node: Node<'a>, call: &Call<'a>) -> Option<Rc<TypeInfo>> {
        let Some(Receiver::Node(r)) = &call.receiver else { return None };
        if !self.lang.call_constructs() || !call.name.starts_with(|c: char| c.is_uppercase()) {
            return None;
        }
        self.lookup(&format!("{}.{}", self.path(*r)?, call.name), &self.at(node), false)
    }

    /// The value of a method of `self` named without a receiver, when no repository subclass redefines it.
    fn self_call(&self, node: Node<'a>, name: &str, args: &Args<'a>, depth: usize) -> Option<Val> {
        let Val { ty: Ty::Instance(t), .. } = self.this(node)? else { return None };
        if self.redefined(&t, name) {
            return None;
        }
        self.member_value(node, &Val::new(Ty::Instance(t)), name, args, depth)
    }

    /// Every block around a node, up to its method, is given to a method of a collection: it runs with the same `self`.
    fn keeps_self(&self, node: Node<'a>) -> bool {
        let mut n = node;
        while let Some(p) = self.parent(n) {
            match p.kind() {
                "method" | "singleton_method" => return true,
                "block" | "do_block" | "lambda" => {
                    let Some(Ex::Call(Call { receiver: Some(Receiver::Node(r)), name, .. })) = self.parent(p).map(|c| self.lang.expr(c, self.src)) else { return false };
                    let on_library = match self.lang.expr(r, self.src) {
                        // the elements do not matter
                        Ex::List(ty, _) => self.lang.item_closure(ty, &name),
                        _ => matches!(self.type_of(r, 1), Some(Val { ty: Ty::Library(ty, _), .. }) if self.lang.item_closure(&ty, &name)),
                    };
                    if !on_library {
                        return false;
                    }
                }
                _ => {}
            }
            n = p;
        }
        false
    }

    /// A repository subclass declares a method with this name, or mixes in members that may be one.
    fn redefined(&self, t: &TypeInfo, name: &str) -> bool {
        self.ws.descendants(t).iter().any(|(u, i)| {
            let d = &u.types[*i];
            d.methods.iter().any(|m| m.name.eq_ignore_ascii_case(name)) || !d.mixins.is_empty() || d.dynamic || self.ws.applied.contains_key(&d.fqn)
        })
    }

    /// The one free function a name stands for: of the file, else of the files it sees.
    fn free_function(&self, name: &str, node: Node<'a>) -> Option<(Rc<Unit>, usize)> {
        let of = |u: &Rc<Unit>| -> Vec<(Rc<Unit>, usize)> { u.functions.iter().enumerate().filter(|(_, m)| m.name == name).map(|(k, _)| (u.clone(), k)).collect() };
        let mut all = of(&self.unit);
        if all.is_empty() {
            all = self.lang.visible_files(self.ws, name, &self.at(node)).iter().filter_map(|p| self.ws.unit(p)).flat_map(|u| of(&u)).collect();
        }
        if all.len() == 1 { all.pop() } else { None }
    }

    /// `Module.f(…)`: the one free function of that name in the module.
    fn module_function(&self, node: Node<'a>, call: &Call<'a>) -> Option<Decision> {
        let Some(Receiver::Node(r)) = &call.receiver else { return None };
        let module = self.path(*r)?;
        let all: Vec<(Rc<Unit>, usize)> = self.lang.module_files(self.ws, &module, &call.name, &self.at(node)).iter().filter_map(|p| self.ws.unit(p))
            .flat_map(|u| u.functions.iter().enumerate().filter(|(_, m)| m.name == call.name && fits(m, &call.args)).map(|(k, _)| (u.clone(), k)).collect::<Vec<_>>()).collect();
        let [(unit, k)] = &all[..] else { return None };
        let m = &unit.functions[*k];
        self.ws.node(&unit.path, &m.name, (m.line, m.name_line), true).map(|id| Decision::Edge(id, "free_function"))
    }

    /// The type of a variable another file declares at its top.
    fn foreign_global(&self, name: &str, node: Node<'a>, depth: usize) -> Option<Val> {
        let all: Vec<(Rc<Unit>, Field)> = self.lang.visible_files(self.ws, name, &self.at(node)).iter().filter_map(|p| self.ws.unit(p))
            .flat_map(|u| u.globals.iter().filter(|g| g.name == name).map(|g| (u.clone(), g.clone())).collect::<Vec<_>>()).collect();
        let [(unit, g)] = &all[..] else { return None };
        let at = At::new(unit.clone(), Vec::new());
        match (&g.ty, &g.init) {
            (Some(ty), _) => self.typed_text(ty, &at, depth + 1),
            (None, Some(init)) => self.init(init, &at, depth + 1),
            _ => None,
        }
    }

    fn constructs(&self, name: &str) -> bool {
        matches!((self.lang.language(), name), ("ruby", "new") | ("swift", "init") | ("dart", "new"))
    }

    /// `self`: the enclosing instance, or the type itself in a static member.
    fn this(&self, node: Node<'a>) -> Option<Val> {
        let mut n = node;
        while let Some(p) = self.parent(n) {
            if self.lang.closed_scope(p) || self.lang.type_node(p, self.src) {
                break;
            }
            if self.lang.rebinds_self(p, self.src, self.ws) {
                return None;
            }
            n = p;
        }
        let t = self.enclosing(node)?;
        let ty = if self.lang.static_context(node, self.src) { Ty::Static(t) } else { Ty::Instance(t) };
        Some(Val::new(ty))
    }

    fn receiver(&self, node: Node<'a>, receiver: &Receiver<'a>, depth: usize) -> Option<Val> {
        match receiver {
            Receiver::Node(r) => self.type_of(*r, depth + 1),
            Receiver::Type(name) => self.static_type(name, node),
            Receiver::This => self.this(node),
            Receiver::Super => Some(Val::new(Ty::Instance(self.superclass(&*self.enclosing(node)?)?))),
        }
    }

    /// The one superclass of a type, when it is a type of the repository.
    fn superclass(&self, t: &TypeInfo) -> Option<Rc<TypeInfo>> {
        match &self.supertypes(t).groups[1][..] {
            [Step::Type(s)] => Some(s.clone()),
            _ => None,
        }
    }

    /// A type named where a value stands.
    fn static_type(&self, name: &str, node: Node<'a>) -> Option<Val> {
        let at = self.at(node);
        let t = match name {
            "self" | "Self" | "static" => self.enclosing(node)?,
            "parent" => self.superclass(&*self.enclosing(node)?)?,
            _ => self.lookup(name, &at, true).or_else(|| self.lookup(name, &at, false))?,
        };
        Some(Val::new(Ty::Static(t)))
    }

    /// `a.b.T`: a qualified type name written as member accesses, when no part of it is a value.
    fn qualified_type(&self, node: Node<'a>) -> Option<Val> {
        self.static_type(&self.path(node)?, node)
    }

    /// `a.b.c`, when `a` is no value.
    fn path(&self, node: Node<'a>) -> Option<String> {
        let mut names = Vec::new();
        let mut n = node;
        loop {
            match self.lang.expr(n, self.src) {
                Ex::Field(receiver, name) => {
                    names.push(name);
                    n = receiver;
                }
                Ex::Name(name) => {
                    if self.named(&name, n, 0).is_some() {
                        return None;
                    }
                    names.push(name);
                    break;
                }
                _ => return None,
            }
        }
        names.reverse();
        Some(names.join("."))
    }

    fn edge(&self, found: Found, flow: &'static str) -> Option<Decision> {
        let Found::One(unit, i, j) = found else { return None };
        let m = &unit.types[i].methods[j];
        // an attribute, or a member of a class without a name, is no function of the repository
        if m.accessor || unit.types[i].local && unit.types[i].name.is_empty() {
            return None;
        }
        self.ws.node(&unit.path, &m.name, (m.line, m.name_line), true).map(|id| Decision::Edge(id, flow))
    }

    /// the constructor the arguments fit, else the type when it declares none.
    fn construct(&self, t: &TypeInfo, args: &Args<'a>, named: Option<&str>) -> Option<Decision> {
        let mut all = 0;
        let mut fit = Vec::new();
        for (unit, i) in t.parts.iter().chain(&t.extensions) {
            for (j, m) in unit.types[*i].methods.iter().enumerate().filter(|(_, m)| m.is_ctor) {
                // `T(…)` is never the constructor `T.name`
                let unnamed = m.name == t.name || matches!(m.name.as_str(), "this" | "init" | "initialize" | "__construct");
                if named.map_or(!unnamed, |n| n != m.name) {
                    continue;
                }
                all += 1;
                if !self.lang.overloads() || fits(m, args) {
                    fit.push((unit.clone(), *i, j));
                }
            }
        }
        if fit.len() > 1 && !args.nodes.is_empty() {
            fit = self.by_types(fit, args);
        }
        match (all, fit.len()) {
            (_, 1) => {
                let (u, i, j) = fit.pop()?;
                if u.types[i].methods[j].line == 0 {
                    // a constructor written in the header of the type
                    return self.ws.type_node(t).map(|id| Decision::Edge(id, "construct"));
                }
                self.edge(Found::One(u, i, j), "construct")
            }
            (0, _) if named.is_none() && t.kind != Kind::Interface => {
                // the constructor a dynamic language inherits
                if self.lang.names_call_self() {
                    match self.find_member(t, "initialize", args, false) {
                        // (the one of an ancestor outside the repository makes an object of this class)
                        Found::None | Found::Beyond => {}
                        Found::Unknown if t.parts.iter().any(|(u, i)| u.types[*i].supers.iter().any(|s| s == "Struct")) => {}
                        found => return self.edge(found, "construct"),
                    }
                }
                self.ws.type_node(t).map(|id| Decision::Edge(id, "construct"))
            }
            _ => None,
        }
    }

    /// The function the call at a node runs; `raw` is the name the parser reports.
    fn decide(&self, node: Node<'a>, raw: &str) -> Option<Decision> {
        self.viewer.replace(self.enclosing(node));
        self.rebound.set(self.in_rebound_closure(node));
        match self.lang.expr(node, self.src) {
            Ex::New(written, args) => {
                let w = self.lang.written(&written)?;
                let at = self.at(node);
                let t = match w.name.as_str() {
                    "self" | "static" => self.enclosing(node)?,
                    _ => self.lookup(&w.name, &at, false)?,
                };
                self.construct(&t, &args, None)
            }
            Ex::Call(call) => match self.lang.setter(node, &call.name, raw, self.src) {
                Some(setter) => self.decide_call(node, &Call { receiver: call.receiver, name: setter, args: Args::count(1) }),
                None => self.decide_call(node, &call),
            },
            Ex::Name(name) if self.lang.names_call_self() => self.decide_call(node, &Call { receiver: None, name, args: Args::default() }),
            Ex::Delegate(through_super, name, args) => {
                let t = self.enclosing(node)?;
                let target = if through_super { self.superclass(&t)? } else { t };
                self.construct(&target, &args, name.as_deref())
            }
            Ex::Apply(inner, args) => {
                let v = self.type_of(inner, 0)?;
                let Ty::Instance(t) = &v.ty else { return None };
                self.edge(self.find_member(t, self.lang.call_operator(false)?, &args, false), "call_operator")
            }
            Ex::Operator(left, name, args) => {
                let v = self.type_of(left, 0)?;
                let Ty::Instance(t) = &v.ty else { return None };
                self.edge(self.find_member(t, &name, &args, args.nodes.len() == 2), "class_operator")
            }
            // a member named without an argument list
            Ex::Field(receiver, name) => {
                let v = self.type_of(receiver, 0)?;
                match self.lang.setter(node, &name, raw, self.src) {
                    Some(setter) => self.member_decision(node, receiver, &v, &setter, &Args::count(1)),
                    None => self.member_decision(node, receiver, &v, &name, &Args::default()),
                }
            }
            _ => None,
        }
    }

    fn decide_call(&self, node: Node<'a>, call: &Call<'a>) -> Option<Decision> {
        let Some(receiver) = &call.receiver else {
            match if call.name == "new" && self.lang.names_call_self() { None } else { self.named(&call.name, node, 0) } {
                Some(Named::Function(line, _)) => return Some(Decision::Edge(self.ws.node(&self.unit.path, &call.name, (line, line), true)?, "local_function")),
                Some(Named::Value(v)) => {
                    // `x(…)` on an object of a class with a call operator
                    let Ty::Instance(t) = &v?.ty else { return None };
                    return self.edge(self.find_member(t, self.lang.call_operator(false)?, &call.args, false), "call_operator");
                }
                Some(Named::Method(t)) => return self.edge(self.own_call(&t, &call.name, &call.args, node).0, "implicit_member"),
                Some(Named::Unknown) => return None,
                None => {}
            }
            // Ruby: a method of `self` in a block that runs with the same `self`
            if self.lang.names_call_self() && call.name != "new" {
                let Val { ty: Ty::Instance(t), .. } = self.this(node)? else { return None };
                return if self.redefined(&t, &call.name) || !self.keeps_self(node) { None } else { self.edge(self.find_member(&t, &call.name, &call.args, false), "implicit_member") };
            }
            // Ruby `new` in a method of the class: its constructor, when no subclass of the repository has another
            if call.name == "new" && self.lang.names_call_self() {
                let Val { ty: Ty::Static(t), .. } = self.this(node)? else { return None };
                self.built(Val::new(Ty::Instance(t.clone())))?;
                return if self.redefined(&t, "initialize") { None } else { self.construct(&t, &call.args, None) };
            }
            if !self.lang.call_constructs() || self.unit.functions.iter().any(|f| f.name == call.name) {
                return None;
            }
            let at = self.at(node);
            let class = self.lookup(&call.name, &at, false);
            // `T(…)` of a companion object with `apply`
            if let Some(object) = self.lookup(&call.name, &at, true).filter(|o| o.kind == Kind::Object) {
                match self.find_member(&object, "apply", &call.args, false) {
                    Found::None if class.as_ref().is_some_and(|c| c.parts.iter().any(|(u, i)| u.types[*i].case_class)) => {}
                    found => return self.edge(found, "construct"),
                }
            }
            return self.construct(&*class?, &call.args, None);
        };
        if let Receiver::Super = receiver {
            let t = self.enclosing(node)?;
            // `super` starts the lookup after the type itself: its mixins, its superclass
            let mut hits: Vec<Decision> = Vec::new();
            let supers = self.supertypes(&t);
            if self.ws.applied.contains_key(&t.key) || t.parts.iter().any(|(u, i)| u.types[*i].private && self.lang.names_call_self()) {
                return None;
            }
            for (g, group) in supers.groups.iter().enumerate() {
                if g == 2 && self.lang.lexical_first() {
                    break;
                }
                for s in group {
                    let s = match s {
                        Step::Type(s) => s,
                        Step::Missing(w) if self.outside(w, &call.name) => return None,
                        Step::Missing(_) => continue,
                    };
                    match self.find(s, &call.name, &call.args, false, false) {
                        Found::None => {}
                        Found::Unknown | Found::Beyond => return None,
                        found => hits.push(self.edge(found, "super_class")?),
                    }
                    if g == 0 && !self.lang.by_reference() && !hits.is_empty() {
                        break;
                    }
                }
                if !hits.is_empty() {
                    break;
                }
            }
            hits.dedup();
            return if hits.len() == 1 { hits.pop() } else { None };
        }
        let Some(v) = self.receiver(node, receiver, 0) else {
            if let Some(m) = self.module_function(node, call) {
                return Some(m);
            }
            return self.construct(&*self.qualified_construction(node, call)?, &call.args, None);
        };
        if let Ty::Static(t) = &v.ty {
            if self.constructs(&call.name) && !(self.lang.names_call_self() && self.own_new(t)) && !matches!(self.find_member(t, &call.name, &call.args, true), Found::One(..)) {
                return self.construct(t, &call.args, None);
            }
            if own_constructor(t, &call.name) {
                return self.construct(t, &call.args, Some(&call.name));
            }
        }
        let receiver_node = match receiver { Receiver::Node(n) => *n, _ => node };
        self.member_decision(node, receiver_node, &v, &call.name, &call.args)
    }

    fn member_decision(&self, node: Node<'a>, receiver: Node<'a>, v: &Val, name: &str, args: &Args<'a>) -> Option<Decision> {
        let (t, statics) = match &v.ty {
            Ty::Instance(t) => (t, false),
            Ty::Static(t) => (t, true),
            Ty::Library(..) => return None,
        };
        if v.optional && self.lang.strict_optional() && !optional_chain(node, receiver, self.src) {
            return None;
        }
        // a property that may hold a function beside a method of the same name: either may be the one called
        if args.count.is_some() && !self.lang.dynamic() && self.properties(t, name, statics).any(|ty| ty.is_none_or(|ty| ty.contains("->") || ty.contains("=>") || ty.contains("Function"))) {
            return None;
        }
        let found = self.find_member(t, name, args, statics);
        let on_self = receiver.id() == node.id() || matches!(self.lang.expr(receiver, self.src), Ex::This);
        if (on_self || v.loose) && self.lang.closed_self() && matches!(found, Found::One(..)) {
            let enclosing = v.loose || self.enclosing(node).is_some_and(|e| e.key == t.key);
            if enclosing && self.redefined(t, name) {
                return None;
            }
        }
        let found = match found {
            Found::None if !statics => self.implicit_member(t, name, args, node),
            found => found,
        };
        match found {
            Found::None | Found::Beyond => Some(Decision::Typed(t.name.clone(), "receiver_type")),
            Found::Unknown => None,
            Found::One(u, i, j) => {
                if !self.reachable(&u, i, j, self.receiver_of(node).as_ref()) {
                    return None;
                }
                self.edge(Found::One(u, i, j), if statics { "static_member" } else { "receiver_type" })
            }
        }
    }
}

/// `T.named(…)`: a constructor of `T` with that name.
fn own_constructor(t: &TypeInfo, name: &str) -> bool {
    t.parts.iter().any(|(u, i)| u.types[*i].methods.iter().any(|m| m.is_ctor && m.name == name && m.name != t.name))
}

fn same_type(a: Option<&Val>, b: Option<&Val>) -> bool {
    match (a, b) {
        (Some(Val { ty: Ty::Instance(x), .. }), Some(Val { ty: Ty::Instance(y), .. })) => x.key == y.key,
        (Some(Val { ty: Ty::Library(x, a), .. }), Some(Val { ty: Ty::Library(y, b), .. })) => {
            x == y && a.len() == b.len() && a.iter().zip(b).all(|(p, q)| p.is_none() && q.is_none() || same_type(p.as_ref(), q.as_ref()))
        }
        _ => false,
    }
}

/// The receiver is followed by `?` (`r?.m()`).
fn optional_chain(node: Node, receiver: Node, src: &Source) -> bool {
    src[receiver.end_byte()..node.end_byte()].iter().find(|b| !b.is_ascii_whitespace()) == Some(&b'?')
}

/// Whether a method accepts the arguments of a call.
fn fits(m: &Method, args: &Args) -> bool {
    if args.any {
        return true;
    }
    if let (Some(params), Some(labels)) = (&m.labels, &args.labels) {
        let mut k = 0;
        for (i, (label, default, variadic)) in params.iter().enumerate() {
            if k < labels.len() && labels[k] == *label {
                k += 1;
                while *variadic && k < labels.len() && labels[k].is_none() {
                    k += 1;
                }
                continue;
            }
            // the trailing closures fill the last parameters
            if k == labels.len() && params.len() - i <= args.trailing {
                return true;
            }
            if !*default && !*variadic {
                return false;
            }
        }
        return k == labels.len() && args.trailing == 0;
    }
    match (m.arity, args.count) {
        // a method without a parameter list: its result takes the arguments
        (None, _) => true,
        (Some((min, _)), None) => min == 0,
        (Some((min, max)), Some(n)) => min <= n && n <= max,
    }
}

/// The type parameters a node declares, with their written bounds.
fn type_parameters(node: Node, src: &Source) -> Vec<Param> {
    let mut out: Vec<Param> = Vec::new();
    let mut cursor = node.walk();
    for list in node.named_children(&mut cursor).filter(|c| c.kind() == "type_parameters") {
        for p in named_children(list) {
            // Scala writes the bound of a parameter after it, in the same list
            if p.kind().ends_with("_bound") {
                if let (Some(last), Some(b)) = (out.last_mut(), p.child_by_field_name("type")) {
                    last.bound = (p.kind() == "upper_bound").then(|| text(b, src).to_owned());
                }
                continue;
            }
            let name = if p.named_child_count() == 0 { Some(p) } else {
                p.child_by_field_name("name").filter(|n| matches!(n.kind(), "identifier" | "type_identifier" | "name")).or_else(|| p.named_child(0))
            };
            let bound = p.child_by_field_name("bound").or_else(|| p.child_by_field_name("name").filter(|n| n.kind() == "user_type"));
            out.extend(name.map(|n| Param { name: text(n, src).to_owned(), bound: bound.map(|b| text(b, src).to_owned()) }));
        }
    }
    out
}

/// Every simple name written inside a pattern.
fn names_in(node: Node, src: &Source, kinds: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![node];
    while let Some(n) = stack.pop() {
        if kinds.contains(&n.kind()) {
            out.push(text(n, src).to_owned());
        }
        stack.extend(named_children(n));
    }
    out
}

fn child_of_kind<'t>(node: Node<'t>, kinds: &[&str]) -> Option<Node<'t>> {
    named_children(node).into_iter().find(|c| kinds.contains(&c.kind()))
}

fn is_operator(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c.is_ascii_punctuation() && c != '_')
}

fn has_token(node: Node, token: &str) -> bool {
    (0..node.child_count()).filter_map(|i| node.child(i as _)).any(|c| c.kind() == token)
}

fn line(node: Node) -> usize {
    node.start_position().row + 1
}

/// `text` split at the top-level `sep`, outside every bracket.
fn split_top(text: &str, sep: char) -> Vec<&str> {
    let (mut depth, mut start, mut out) = (0i32, 0, Vec::new());
    for (i, c) in text.char_indices() {
        match c {
            '(' | '[' | '<' | '{' => depth += 1,
            ')' | ']' | '>' | '}' => depth -= 1,
            _ if c == sep && depth == 0 => {
                out.push(text[start..i].trim());
                start = i + c.len_utf8();
            }
            _ => {}
        }
    }
    out.push(text[start..].trim());
    out
}

/// `Name<A, B>` with the given brackets: a dotted name and its arguments; anything else is not a class type.
fn generic(text: &str, open: char, close: char, parse: &dyn Fn(&str) -> Option<Written>) -> Option<Written> {
    let (head, args) = match text.find(open) {
        Some(i) => {
            let inner = text[i + 1..].trim_end().strip_suffix(close)?;
            (text[..i].trim(), split_top(inner, ',').into_iter().map(|a| parse(a).unwrap_or_default()).collect())
        }
        None => (text, Vec::new()),
    };
    let valid = !head.is_empty() && head.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | '\\' | ':' | '$')) && !head.starts_with(|c: char| c.is_ascii_digit());
    valid.then(|| Written { name: head.to_owned(), args, optional: false })
}

/// The construction or static factory call a value is, for the readers of other files.
fn init_of(lang: &dyn Syntax, node: Node, src: &Source) -> Init {
    let mut node = node;
    while let Ex::Same(inner) = lang.expr(node, src) {
        node = inner;
    }
    match lang.expr(node, src) {
        // `new T { … }` is of a class of its own
        Ex::New(..) if named_children(node).into_iter().any(|c| !lang.type_kinds().contains(&c.kind()) && lang.type_node(c, src)) => Init::Unknown,
        Ex::New(ty, _) => Init::New(ty),
        Ex::Cast(ty) => Init::New(ty),
        Ex::OwnField(name) => Init::Own(name),
        Ex::Field(o, name) if matches!(lang.expr(o, src), Ex::This) => Init::Own(name),
        Ex::Call(Call { receiver: None, name, args }) if lang.call_constructs() && name.starts_with(|c: char| c.is_uppercase()) => Init::Built(name, args.count.unwrap_or(0)),
        // Ruby `new` without a receiver: an object of the class it is called on
        Ex::Call(Call { receiver: None, name, .. }) if name == "new" && lang.names_call_self() => Init::New(name),
        Ex::Call(Call { receiver: Some(Receiver::Node(r)), name, args }) => match lang.expr(r, src) {
            Ex::Name(t) | Ex::Type(t) if t.starts_with(|c: char| c.is_uppercase()) => {
                if matches!((lang.language(), name.as_str()), ("ruby", "new") | ("swift", "init")) {
                    Init::New(t)
                } else {
                    Init::Static(t, name, args.count.unwrap_or(0))
                }
            }
            _ => Init::Unknown,
        },
        _ => Init::Unknown,
    }
}

/// the open sites of the languages above; the edges and the sites each caller keeps are added to
/// the lists of the common pass, which writes them.
/// Only the languages `within` accepts.
pub(super) fn resolve(graph: &CodeGraph, within: &dyn Fn(&str) -> bool, edges: &mut Vec<(NodeId, NodeId, PropertyMap)>, updates: &mut Vec<(NodeId, Vec<Value>, HashSet<usize>)>) {
    let mut by_file: BTreeMap<(&'static str, String), Vec<NodeId>> = BTreeMap::new();
    for (id, node) in graph.iter_nodes() {
        let Some(lang) = node.properties.get_string("language").filter(|l| within(l)).and_then(syntax) else { continue };
        let Some(path) = node.properties.get_string("path") else { continue };
        if node.properties.get_string("unresolved_call_sites").is_none_or(|raw| raw.len() <= 2) {
            continue;
        }
        by_file.entry((lang.language(), path.to_owned())).or_default().push(id);
    }
    // no site tells where an operator is used or a function is named: every file is read
    for (_, node) in graph.iter_nodes().filter(|(_, n)| n.node_type == NodeType::CodeFile) {
        let Some(lang) = node.properties.get_string("language").filter(|l| within(l)).and_then(syntax) else { continue };
        if let Some(path) = node.properties.get_string("path") {
            by_file.entry((lang.language(), path.to_owned())).or_default();
        }
    }
    let mut workspaces: HashMap<&'static str, Workspace> = HashMap::new();
    for ((language, path), callers) in by_file {
        if crate::index_operation::quiesce_pending() {
            break;
        }
        let Some(lang) = syntax(language) else { continue };
        let Some((tree, src)) = parse(lang, &path) else { continue };
        let ws = workspaces.entry(language).or_insert_with(|| Workspace::new(graph, lang));
        let Some(unit) = ws.unit(&path) else { continue };
        let src = Source::new(tree.root_node(), &src);
        let eval = Eval::new(ws, lang, unit, &src);
        let values = eval.function_values(tree.root_node(), edges);
        for caller in callers {
            let Ok(node) = graph.get_node(caller) else { continue };
            let sites: Vec<Value> = node.properties.get_string("unresolved_call_sites")
                .and_then(|s| serde_json::from_str(s).ok()).unwrap_or_default();
            let mut resolved = HashSet::new();
            let mut changed = false;
            let mut out = sites.clone();
            // the operators are found again below, wherever they were found before
            resolved.extend(sites.iter().enumerate().filter(|(_, s)| s["kind"] == "operator").map(|(i, _)| i));
            // a function named as a value is no call left open
            resolved.extend(sites.iter().enumerate().filter(|(_, s)| {
                let at = (s["startByte"].as_u64().unwrap_or(0) as usize, s["endByte"].as_u64().unwrap_or(0) as usize);
                values.iter().any(|(c, start, end, name)| *c == caller && *start <= at.0 && at.1 <= *end && s["rawCallee"] == name.as_str())
            }).map(|(i, _)| i));
            let order: Vec<(usize, &Value)> = sites.iter().enumerate().filter(|(_, s)| s["kind"] != "operator" && lang.eligible(s)).collect();
            let mut calls: Vec<(usize, &Value, Node)> = Vec::new();
            for (ordinal, site) in order {
                if resolved.contains(&ordinal) {
                    continue;
                }
                let Some(start) = site["startByte"].as_u64().map(|b| b as usize) else { continue };
                // the site covers the call (Dart) or the name of its callee
                let end = site["endByte"].as_u64().map_or(start + 1, |b| b as usize).max(start + 1);
                let whole = tree.root_node().named_descendant_for_byte_range(start, end)
                    // (the name alone may be the one of a call: `new` in `T.new`)
                    .filter(|n| n.start_byte() == start && n.end_byte() == end && n.named_child_count() > 0 && matches!(lang.expr(*n, &src), Ex::Call(_) | Ex::New(..) | Ex::Delegate(..)));
                let call = whole.or_else(|| tree.root_node().named_descendant_for_byte_range(start, start + 1)
                    .filter(|n| n.start_byte() == start).and_then(|n| lang.call_at(n, &src)));
                calls.extend(call.map(|c| (ordinal, site, c)));
            }
            // the inner calls first: the receivers and the arguments of the others are then known
            calls.sort_by_key(|(_, _, c)| (c.end_byte(), std::cmp::Reverse(c.start_byte())));
            for (ordinal, site, call) in calls {
                match eval.decide(call, site["rawCallee"].as_str().unwrap_or("")) {
                    Some(Decision::Edge(target, flow)) => {
                        let id = site_id(site, &path, caller, ordinal);
                        edges.push((caller, target, edge_props(site, &id, flow)));
                        resolved.insert(ordinal);
                    }
                    Some(Decision::Typed(ty, via)) => {
                        out[ordinal]["flowType"] = ty.into();
                        out[ordinal]["flowVia"] = via.into();
                        changed = true;
                    }
                    _ => {}
                }
            }
            if !resolved.is_empty() || changed {
                updates.push((caller, out, resolved));
            }
        }
        if !ws.operators.is_empty() {
            eval.operators(tree.root_node(), edges);
        }

    }
}
