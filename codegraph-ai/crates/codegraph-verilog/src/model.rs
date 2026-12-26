// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! the facts of a file as
//! the union of its preprocessor projections. The first projection (no external macro
//! defined) must preprocess; its residual syntax errors make the model partial (
//! the other items stay). Another projection that does not parse (e.g. it reaches `` `error ``)
//! is an invalid configuration and contributes nothing.

use crate::parse::{self, Parsed};
use crate::pp;
use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Unit {
    pub kind: String,
    pub name: String,
    pub line: usize,
    pub col: usize,
    pub start_line: usize,
    pub end_line: usize,
    /// the unit it is nested in.
    pub parent: Option<usize>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Func {
    /// Index into `units` (None: `$unit`).
    pub unit: Option<usize>,
    pub kind: String,
    pub name: String,
    pub line: usize,
    pub col: usize,
    pub start_line: usize,
    pub end_line: usize,
    pub ports: usize,
    #[serde(skip)]
    pub complexity: codegraph_parser_api::ComplexityMetrics,
    /// a method of a class-body fragment file (never a target, calls `class_method`).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub class_item: bool,
    /// declared `virtual` in a class body.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub is_virtual: bool,
    pub is_static: bool,
    /// the generate block it is declared in: line and column of `begin` and of `end`.
    pub region: Option<((usize, usize), (usize, usize))>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Instance {
    /// None in a fragment file (module items of the unit that includes it).
    pub unit: Option<usize>,
    pub module: String,
    pub opaque: bool,
    pub name: String,
    pub line: usize,
    pub col: usize,
    pub params: Vec<String>,
    pub param_count: usize,
    pub ports: Vec<String>,
    pub port_count: usize,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Call {
    pub unit: Option<usize>,
    pub func: Option<usize>,
    pub name: String,
    pub qualified: bool,
    pub scope: Option<String>,
    pub line: usize,
    pub col: usize,
    pub args: usize,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub class_item: bool,
    /// the receiver of a member call (`this`, `super`, or the class a variable `x` of the scope is
    /// declared with).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub receiver: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct IncludeFact {
    pub name: String,
    pub line: usize,
    /// The unit the inclusion is in (None: `$unit`).
    pub unit: Option<usize>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ImportFact {
    pub unit: Option<usize>,
    /// None: a DPI import of `name`.
    pub package: Option<String>,
    /// None: `p::*`.
    pub name: Option<String>,
    /// declared in a statement block of the function `func` (None: outside functions).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub block: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub func: Option<usize>,
    /// a block import's position and the end of its block (None: not closed).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<(usize, usize)>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end: Option<(usize, usize)>,
}

/// a type alias (`typedef`) of a unit, a function or `$unit`.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Typedef {
    pub region: Option<((usize, usize), (usize, usize))>,
    pub unit: Option<usize>,
    pub func: Option<usize>,
    pub name: String,
    pub line: usize,
    pub col: usize,
    pub start_line: usize,
    pub end_line: usize,
}

/// a bodyless method of a class (`extern`/`pure virtual` function or task).
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Prototype {
    /// None in a class-body fragment file.
    pub unit: Option<usize>,
    pub kind: String,
    pub name: String,
    pub pure: bool,
    /// `virtual` or `pure virtual`.
    pub is_virtual: bool,
    pub is_static: bool,
    pub line: usize,
    pub col: usize,
    pub start_line: usize,
    pub end_line: usize,
}

/// an `extends`/`implements` clause of a class (interface class) header.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Supertype {
    pub unit: usize,
    pub relation: String,
    pub name: String,
    pub scope: Option<String>,
    pub line: usize,
    pub col: usize,
}

/// a use of a type name, a reference site of its scope.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct TypeRef {
    pub unit: Option<usize>,
    pub func: Option<usize>,
    pub name: String,
    pub scope: Option<String>,
    pub line: usize,
    pub col: usize,
}

/// a macro of unknown text that may declare members (or, `header`, bases) of the class
/// `unit` (None: at `$unit`, for class-body fragments).
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ClassMacro {
    pub unit: Option<usize>,
    pub header: bool,
    pub line: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct Rejected {
    pub defined: Vec<String>,
    pub error: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Model {
    pub units: Vec<Unit>,
    pub funcs: Vec<Func>,
    pub instances: Vec<Instance>,
    pub calls: Vec<Call>,
    pub includes: Vec<IncludeFact>,
    pub imports: Vec<ImportFact>,
    /// declarations only; never in the `verilog_model` the resolver reads.
    pub typedefs: Vec<Typedef>,
    pub prototypes: Vec<Prototype>,
    /// class header clauses and type name uses (outside the `verilog_model`).
    pub supertypes: Vec<Supertype>,
    pub type_refs: Vec<TypeRef>,
    /// macros of unknown text in class bodies and headers (and at `$unit`).
    pub class_macros: Vec<ClassMacro>,
    /// the residual syntax errors of the first projection (`line:col
    /// message`); its other items are in the model.
    pub partial: Vec<String>,
    /// Configurations: the external macros each projection defines.
    pub configurations: Vec<Vec<String>>,
    pub rejected: Vec<Rejected>,
}

pub struct ModelError {
    pub line: usize,
    pub col: usize,
    pub message: String,
}

type UnitKey = (String, String, usize, usize);

/// `sv`: SystemVerilog (`.sv`, `.svh`), else Verilog (`.v`, `.vh`).
pub fn build(src: &str, sv: bool) -> Result<Model, ModelError> {
    let projections = pp::projections(src);
    let mut m = Model::default();
    let mut units: BTreeMap<UnitKey, usize> = BTreeMap::new();
    let mut funcs: BTreeMap<(Option<usize>, String, String, usize, usize), usize> = BTreeMap::new();
    for (k, p) in projections.iter().enumerate() {
        let defined: Vec<String> = p.defined.iter().cloned().collect();
        let parsed = match (p.run.errors.first(), parse::parse(&p.run.tokens, sv)) {
            (None, Ok(parsed)) if parsed.errors.is_empty() || k == 0 => {
                m.partial.extend(parsed.errors.iter().map(|e| format!("{}:{} {}", e.line, e.col, e.message)));
                parsed
            }
            (error, result) => {
                let (line, col, message) = match (error, result) {
                    (Some(e), _) => (0, 0, e.clone()),
                    (None, Err(e)) => (e.line, e.col, e.message),
                    (None, Ok(parsed)) => {
                        let e = &parsed.errors[0];
                        (e.line, e.col, e.message.clone())
                    }
                };
                if k == 0 {
                    return Err(ModelError { line, col, message });
                }
                m.rejected.push(Rejected { defined, error: format!("{line}:{col} {message}") });
                continue;
            }
        };
        m.configurations.push(defined);
        merge(&mut m, &mut units, &mut funcs, &parsed, &p.run);
    }
    Ok(m)
}

fn merge(
    m: &mut Model,
    units: &mut BTreeMap<UnitKey, usize>,
    funcs: &mut BTreeMap<(Option<usize>, String, String, usize, usize), usize>,
    parsed: &Parsed,
    run: &pp::Run,
) {
    // projection-local index → model index
    let mut unit_map = Vec::new();
    for u in &parsed.units {
        let key = (u.kind.clone(), u.name.clone(), u.line, u.col);
        let index = *units.entry(key).or_insert_with(|| {
            let parent = u.parent.map(|p| unit_map[p]);
            m.units.push(Unit { kind: u.kind.clone(), name: u.name.clone(), line: u.line, col: u.col, start_line: u.start_line, end_line: u.end_line, parent });
            m.units.len() - 1
        });
        // a configuration may extend the unit (a branch after the others)
        let mu = &mut m.units[index];
        mu.start_line = mu.start_line.min(u.start_line);
        mu.end_line = mu.end_line.max(u.end_line);
        unit_map.push(index);
    }
    let mut func_map = Vec::new();
    for f in &parsed.funcs {
        let unit = f.unit.map(|u| unit_map[u]);
        let key = (unit, f.kind.clone(), f.name.clone(), f.line, f.col);
        let index = *funcs.entry(key).or_insert_with(|| {
            m.funcs.push(Func {
                unit,
                kind: f.kind.clone(),
                name: f.name.clone(),
                line: f.line,
                col: f.col,
                start_line: f.start_line,
                end_line: f.end_line,
                ports: f.ports,
                complexity: f.complexity.clone(),
                class_item: f.class_item,
                is_virtual: f.is_virtual,
                is_static: f.is_static,
                region: f.region.map(|r| parsed.regions[r]),
            });
            m.funcs.len() - 1
        });
        let mf = &mut m.funcs[index];
        mf.end_line = mf.end_line.max(f.end_line);
        mf.is_virtual |= f.is_virtual;
        mf.is_static |= f.is_static;
        func_map.push(index);
    }
    for i in &parsed.instances {
        let fact = Instance {
            unit: i.unit.map(|u| unit_map[u]),
            module: i.module.clone(),
            opaque: i.opaque,
            name: i.name.clone(),
            line: i.line,
            col: i.col,
            params: i.params.clone(),
            param_count: i.param_count,
            ports: i.ports.clone(),
            port_count: i.port_count,
        };
        // one instance whatever the configurations connect (`ifdef inside the lists)
        match m.instances.iter_mut().find(|x| (x.unit, &x.module, &x.name, x.line, x.col) == (fact.unit, &fact.module, &fact.name, fact.line, fact.col)) {
            Some(x) => {
                for p in fact.params {
                    if !x.params.contains(&p) {
                        x.params.push(p);
                    }
                }
                for p in fact.ports {
                    if !x.ports.contains(&p) {
                        x.ports.push(p);
                    }
                }
                x.param_count = x.param_count.max(fact.param_count);
                x.port_count = x.port_count.max(fact.port_count);
            }
            None => m.instances.push(fact),
        }
    }
    for c in &parsed.calls {
        let fact = Call {
            unit: c.unit.map(|u| unit_map[u]),
            func: c.func.map(|f| func_map[f]),
            name: c.name.clone(),
            qualified: c.qualified,
            scope: c.scope.clone(),
            line: c.line,
            col: c.col,
            args: c.args,
            class_item: c.class_item,
            receiver: c.receiver.as_ref().and_then(|r| receiver_class(parsed, c, r)),
        };
        match m.calls.iter_mut().find(|x| (x.unit, x.func, &x.name, x.qualified, x.line, x.col) == (fact.unit, fact.func, &fact.name, fact.qualified, fact.line, fact.col)) {
            Some(x) => x.args = x.args.max(fact.args),
            None => m.calls.push(fact),
        }
    }
    for t in &parsed.typedefs {
        let fact = Typedef {
            region: t.region.map(|r| parsed.regions[r]),
            unit: t.unit.map(|u| unit_map[u]),
            func: t.func.map(|f| func_map[f]),
            name: t.name.clone(),
            line: t.line,
            col: t.col,
            start_line: t.start_line,
            end_line: t.end_line,
        };
        match m.typedefs.iter_mut().find(|x| (x.unit, x.func, &x.name, x.line, x.col) == (fact.unit, fact.func, &fact.name, fact.line, fact.col)) {
            Some(x) => x.end_line = x.end_line.max(fact.end_line),
            None => m.typedefs.push(fact),
        }
    }
    for p in &parsed.prototypes {
        let fact = Prototype {
            unit: p.unit.map(|u| unit_map[u]),
            kind: p.kind.clone(),
            name: p.name.clone(),
            pure: p.pure,
            is_virtual: p.is_virtual,
            is_static: p.is_static,
            line: p.line,
            col: p.col,
            start_line: p.start_line,
            end_line: p.end_line,
        };
        match m.prototypes.iter_mut().find(|x| (x.unit, &x.kind, &x.name, x.line, x.col) == (fact.unit, &fact.kind, &fact.name, fact.line, fact.col)) {
            Some(x) => x.end_line = x.end_line.max(fact.end_line),
            None => m.prototypes.push(fact),
        }
    }
    for c in &parsed.class_macros {
        let fact = ClassMacro { unit: c.unit.map(|u| unit_map[u]), header: c.header, line: c.line };
        if !m.class_macros.contains(&fact) {
            m.class_macros.push(fact);
        }
    }
    for s in &parsed.supertypes {
        let fact = Supertype { unit: unit_map[s.unit], relation: s.relation.clone(), name: s.name.clone(), scope: s.scope.clone(), line: s.line, col: s.col };
        if !m.supertypes.contains(&fact) {
            m.supertypes.push(fact);
        }
    }
    for r in &parsed.type_refs {
        let fact = TypeRef { unit: r.unit.map(|u| unit_map[u]), func: r.func.map(|f| func_map[f]), name: r.name.clone(), scope: r.scope.clone(), line: r.line, col: r.col };
        if !m.type_refs.contains(&fact) {
            m.type_refs.push(fact);
        }
    }
    for i in &parsed.imports {
        let fact = ImportFact { unit: i.unit.map(|u| unit_map[u]), package: i.package.clone(), name: i.name.clone(), block: i.block, func: i.func.map(|f| func_map[f]), at: i.at, end: i.end };
        if !m.imports.contains(&fact) {
            m.imports.push(fact);
        }
    }
    for inc in &run.includes {
        let unit = parsed.unit_spans.iter().filter(|(s, e, _)| *s <= inc.at && inc.at < *e).min_by_key(|(s, e, _)| e - s).map(|(_, _, u)| unit_map[*u]);
        let fact = IncludeFact { name: inc.name.clone(), line: inc.line, unit };
        if !m.includes.contains(&fact) {
            m.includes.push(fact);
        }
    }
}

/// the type name the single declaration of `name` seen from a call writes: in its function, else in
/// its unit (a class property, a variable of the module); a second declaration, or one of the function itself, hides it.
fn receiver_class(parsed: &crate::parse::Parsed, call: &crate::parse::Call, name: &str) -> Option<String> {
    if matches!(name, "this" | "super") {
        return Some(name.to_owned());
    }
    // the unit of a method is its class
    let unit = call.func.map_or(call.unit, |f| parsed.funcs[f].unit);
    for func in [call.func, None] {
        let found: Vec<_> = parsed.type_refs.iter().filter(|r| r.func == func && (func.is_some() || r.unit == unit) && r.declares.iter().any(|d| d == name)).collect();
        match found[..] {
            [one] => {
                let class = one.scope.as_ref().map_or_else(|| one.name.clone(), |s| format!("{s}::{}", one.name));
                return (!parsed.plain_names.contains(name.trim_end_matches("[]"))).then_some(class);
            }
            [] => {}
            _ => return None,
        }
    }
    // `u.f(…)` with `u` the only instance of that name in the unit: `=` and its module
    let mut instances = parsed.instances.iter().filter(|i| i.unit == unit && i.name == name && !i.opaque);
    instances.next().filter(|_| instances.next().is_none()).map(|i| format!("={}", i.module))
}
