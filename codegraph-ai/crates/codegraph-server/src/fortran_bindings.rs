// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! Fortran cross-file
//! evidence. A call site the file could not decide carries its lookup chain (innermost
//! scope outward): USE statements, a host procedure, INCLUDEs, then the external scope.
//! USE resolves through the entity table of the unique repository module with that name
//! (visibility, re-exports); the external scope to the unique external procedure of the
//! site's kind (CALL → subroutine, reference → function). An unknown module or INCLUDE in
//! the chain, generics, intrinsics and multiple candidates stay unresolved.
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// Fortran 2018 intrinsic procedures, FORTRAN 77 specific names and GNU extensions: a
/// reference to one of these names without an EXTERNAL declaration is the intrinsic.
const INTRINSICS: &[&str] = &[
    "abs", "achar", "acos", "acosh", "adjustl", "adjustr", "aimag", "aint", "all", "allocated", "anint", "any", "asin", "asinh",
    "associated", "atan", "atan2", "atanh", "atomic_add", "atomic_and", "atomic_cas", "atomic_define", "atomic_fetch_add",
    "atomic_fetch_and", "atomic_fetch_or", "atomic_fetch_xor", "atomic_or", "atomic_ref", "atomic_xor", "bessel_j0", "bessel_j1",
    "bessel_jn", "bessel_y0", "bessel_y1", "bessel_yn", "bge", "bgt", "bit_size", "ble", "blt", "btest", "ceiling", "char", "cmplx",
    "co_broadcast", "co_max", "co_min", "co_reduce", "co_sum", "command_argument_count", "conjg", "cos", "cosh", "coshape", "count",
    "cpu_time", "cshift", "date_and_time", "dble", "digits", "dim", "dot_product", "dprod", "dshiftl", "dshiftr", "eoshift",
    "epsilon", "erf", "erfc", "erfc_scaled", "event_query", "execute_command_line", "exp", "exponent", "extends_type_of",
    "failed_images", "findloc", "floor", "fraction", "gamma", "get_command", "get_command_argument", "get_environment_variable",
    "get_team", "huge", "hypot", "iachar", "iall", "iand", "iany", "ibclr", "ibits", "ibset", "ichar", "ieor", "image_index",
    "image_status", "index", "int", "ior", "iparity", "ishft", "ishftc", "is_contiguous", "is_iostat_end", "is_iostat_eor", "kind",
    "lbound", "lcobound", "leadz", "len", "len_trim", "lge", "lgt", "lle", "llt", "log", "log_gamma", "log10", "logical", "maskl",
    "maskr", "matmul", "max", "maxexponent", "maxloc", "maxval", "merge", "merge_bits", "min", "minexponent", "minloc", "minval",
    "mod", "modulo", "move_alloc", "mvbits", "nearest", "new_line", "nint", "norm2", "not", "null", "num_images", "out_of_range",
    "pack", "parity", "popcnt", "poppar", "precision", "present", "product", "radix", "random_init", "random_number", "random_seed",
    "range", "rank", "real", "reduce", "repeat", "reshape", "rrspacing", "same_type_as", "scale", "scan", "selected_char_kind",
    "selected_int_kind", "selected_real_kind", "set_exponent", "shape", "shifta", "shiftl", "shiftr", "sign", "sin", "sinh", "size",
    "spacing", "spread", "sqrt", "stopped_images", "storage_size", "sum", "system_clock", "tan", "tanh", "team_number",
    "this_image", "tiny", "trailz", "transfer", "transpose", "trim", "ubound", "ucobound", "unpack", "verify",
    // FORTRAN 77 specific names
    "alog", "alog10", "amax0", "amax1", "amin0", "amin1", "amod", "cabs", "ccos", "cexp", "clog", "csin", "csqrt", "dabs", "dacos",
    "dasin", "datan", "datan2", "dcos", "dcosh", "ddim", "dexp", "dint", "dlog", "dlog10", "dmax1", "dmin1", "dmod", "dnint",
    "dsign", "dsin", "dsinh", "dsqrt", "dtan", "dtanh", "float", "iabs", "idim", "idint", "idnint", "ifix", "isign", "max0", "max1",
    "min0", "min1", "sngl", "zabs", "dcmplx", "dconjg", "dimag", "dreal", "dfloat", "imag", "realpart", "imagpart",
    // GNU extensions
    "abort", "access", "alarm", "and", "or", "xor", "lshift", "rshift", "chdir", "chmod", "ctime", "dtime", "etime", "exit",
    "fdate", "fget", "fgetc", "flush", "fput", "fputc", "free", "fseek", "fstat", "ftell", "gerror", "getarg", "getcwd", "getenv",
    "getgid", "getlog", "getpid", "getuid", "gmtime", "hostnm", "iargc", "idate", "ierrno", "irand", "isatty", "isnan", "itime",
    "kill", "link", "lnblnk", "loc", "lstat", "ltime", "malloc", "mclock", "mclock8", "perror", "rand", "ran", "rename",
    "secnds", "second", "signal", "sizeof", "sleep", "srand", "stat", "symlnk", "system", "time", "time8", "ttynam", "umask",
    "unlink",
];

/// Public entities of the standard intrinsic modules (Fortran 2018 §16.10, §17).
const ISO_C_BINDING: &[&str] = &[
    "c_int", "c_short", "c_long", "c_long_long", "c_signed_char", "c_size_t", "c_int8_t", "c_int16_t", "c_int32_t", "c_int64_t",
    "c_int_least8_t", "c_int_least16_t", "c_int_least32_t", "c_int_least64_t", "c_int_fast8_t", "c_int_fast16_t", "c_int_fast32_t",
    "c_int_fast64_t", "c_intmax_t", "c_intptr_t", "c_ptrdiff_t", "c_float", "c_double", "c_long_double", "c_float_complex",
    "c_double_complex", "c_long_double_complex", "c_bool", "c_char", "c_null_char", "c_alert", "c_backspace", "c_form_feed",
    "c_new_line", "c_carriage_return", "c_horizontal_tab", "c_vertical_tab", "c_ptr", "c_funptr", "c_null_ptr", "c_null_funptr",
    "c_associated", "c_f_pointer", "c_f_procpointer", "c_funloc", "c_loc", "c_sizeof", "c_float128", "c_float128_complex",
];
const ISO_FORTRAN_ENV: &[&str] = &[
    "atomic_int_kind", "atomic_logical_kind", "character_kinds", "character_storage_size", "error_unit", "file_storage_size",
    "input_unit", "integer_kinds", "int8", "int16", "int32", "int64", "iostat_end", "iostat_eor", "iostat_inquire_internal_unit",
    "logical_kinds", "numeric_storage_size", "output_unit", "real_kinds", "real16", "real32", "real64", "real128",
    "stat_failed_image", "stat_locked", "stat_locked_other_image", "stat_stopped_image", "stat_unlocked",
    "stat_unlocked_failed_image", "lock_type", "event_type", "team_type", "current_team", "initial_team", "parent_team",
    "compiler_options", "compiler_version",
];
const IEEE_EXCEPTIONS: &[&str] = &[
    "ieee_flag_type", "ieee_modes_type", "ieee_status_type", "ieee_overflow", "ieee_divide_by_zero", "ieee_invalid",
    "ieee_underflow", "ieee_inexact", "ieee_usual", "ieee_all", "ieee_get_flag", "ieee_get_halting_mode", "ieee_get_modes",
    "ieee_get_status", "ieee_set_flag", "ieee_set_halting_mode", "ieee_set_modes", "ieee_set_status", "ieee_support_flag",
    "ieee_support_halting",
];
const IEEE_ARITHMETIC: &[&str] = &[
    "ieee_class_type", "ieee_round_type", "ieee_signaling_nan", "ieee_quiet_nan", "ieee_negative_inf", "ieee_negative_normal",
    "ieee_negative_denormal", "ieee_negative_subnormal", "ieee_negative_zero", "ieee_positive_zero", "ieee_positive_subnormal",
    "ieee_positive_denormal", "ieee_positive_normal", "ieee_positive_inf", "ieee_other_value", "ieee_nearest", "ieee_to_zero",
    "ieee_up", "ieee_down", "ieee_away", "ieee_other", "ieee_class", "ieee_copy_sign", "ieee_fma", "ieee_get_rounding_mode",
    "ieee_get_underflow_mode", "ieee_int", "ieee_is_finite", "ieee_is_nan", "ieee_is_negative", "ieee_is_normal", "ieee_logb",
    "ieee_max_num", "ieee_max_num_mag", "ieee_min_num", "ieee_min_num_mag", "ieee_next_after", "ieee_next_down", "ieee_next_up",
    "ieee_quiet_eq", "ieee_quiet_ge", "ieee_quiet_gt", "ieee_quiet_le", "ieee_quiet_lt", "ieee_quiet_ne", "ieee_real", "ieee_rem",
    "ieee_rint", "ieee_scalb", "ieee_selected_real_kind", "ieee_set_rounding_mode", "ieee_set_underflow_mode",
    "ieee_signaling_eq", "ieee_signaling_ge", "ieee_signaling_gt", "ieee_signaling_le", "ieee_signaling_lt", "ieee_signaling_ne",
    "ieee_signbit", "ieee_support_datatype", "ieee_support_denormal", "ieee_support_divide", "ieee_support_inf",
    "ieee_support_io", "ieee_support_nan", "ieee_support_rounding", "ieee_support_sqrt", "ieee_support_standard",
    "ieee_support_subnormal", "ieee_support_underflow_control", "ieee_unordered", "ieee_value",
];
const IEEE_FEATURES: &[&str] = &[
    "ieee_features_type", "ieee_datatype", "ieee_denormal", "ieee_divide", "ieee_halting", "ieee_inexact_flag", "ieee_inf",
    "ieee_invalid_flag", "ieee_nan", "ieee_rounding", "ieee_sqrt", "ieee_subnormal", "ieee_underflow_flag",
];

/// Standard modules not in the repository: intrinsic modules by their exact entity lists,
/// `omp_lib` and `mpi`/`mpi_f08` by the prefixes their standards reserve (OpenMP `omp_`,
/// MPI `MPI_`/`PMPI_`). None: the module's content is unknown.
fn standard_module(module: &str, name: &str) -> Option<bool> {
    let listed = |list: &[&str]| list.contains(&name);
    match module {
        "iso_c_binding" => Some(listed(ISO_C_BINDING)),
        "iso_fortran_env" => Some(listed(ISO_FORTRAN_ENV)),
        "ieee_exceptions" => Some(listed(IEEE_EXCEPTIONS)),
        "ieee_arithmetic" => Some(listed(IEEE_ARITHMETIC) || listed(IEEE_EXCEPTIONS)),
        "ieee_features" => Some(listed(IEEE_FEATURES)),
        "omp_lib" | "omp_lib_kinds" => Some(name.starts_with("omp_") || name == "openmp_version"),
        "mpi" | "mpi_f08" => Some(name.starts_with("mpi_") || name.starts_with("pmpi_")),
        _ => None,
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Found {
    Standard,
    Procedure(NodeId),
    /// a derived type (type lookups only).
    Type(NodeId),
    Data,
    Generic,
    External,
    Unknown,
    Absent,
}

struct Module {
    entities: Value,
    /// Module procedures by name; two of one name only exist in CPP alternatives.
    procedures: HashMap<String, Vec<NodeId>>,
    /// derived types of the module by name.
    types: HashMap<String, Vec<NodeId>>,
}

struct Tables {
    modules: HashMap<String, Vec<Module>>,
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default()
}

/// The remote name a USE (`{module, only, renames}`) makes visible as `local`.
fn provides(use_: &Value, local: &str) -> Option<String> {
    let renames: Vec<(String, String)> = use_["renames"]
        .as_array()
        .map(|a| a.iter().filter_map(|p| Some((p[0].as_str()?.to_string(), p[1].as_str()?.to_string()))).collect())
        .unwrap_or_default();
    if let Some((_, remote)) = renames.iter().find(|(l, _)| l == local) {
        return Some(remote.clone());
    }
    match use_["only"].as_array() {
        Some(only) => only.iter().any(|n| n.as_str() == Some(local)).then(|| local.to_string()),
        None => (!renames.iter().any(|(_, r)| r == local)).then(|| local.to_string()),
    }
}

impl Tables {
    /// What `module` exports as `name`.
    fn exported(&self, module: &str, name: &str, visiting: &mut HashSet<String>) -> Found {
        self.exported_as(module, name, false, visiting)
    }

    /// the specific procedures a module gives a generic (its own and those of the modules it uses);
    /// `false` when some of them are not known.
    fn specifics(&self, module: &str, name: &str, out: &mut Vec<NodeId>, visiting: &mut HashSet<String>) -> bool {
        let Some([m]) = self.modules.get(module).map(Vec::as_slice) else { return standard_module(module, name).is_some() };
        if !visiting.insert(module.to_string()) {
            return true;
        }
        let mut complete = m.entities["includes"].as_u64().unwrap_or(0) == 0;
        for procedure in m.entities["specifics"][name].as_array().into_iter().flatten().filter_map(Value::as_str) {
            match m.procedures.get(procedure).map(Vec::as_slice) {
                Some([id]) if !out.contains(id) => out.push(*id),
                Some([_]) => {}
                _ => complete = false,
            }
        }
        for use_ in m.entities["uses"].as_array().into_iter().flatten() {
            let remote = if name.starts_with("operator(") {
                use_["only"].as_array().is_none_or(|o| o.iter().any(|n| n == "operator")).then(|| name.to_string())
            } else {
                provides(use_, name)
            };
            if let Some(remote) = remote {
                complete &= self.specifics(use_["module"].as_str().unwrap_or(""), &remote, out, visiting);
            }
        }
        complete
    }

    /// `want_type` looks the name up as a type first (a generic may share a type's name).
    fn exported_as(&self, module: &str, name: &str, want_type: bool, visiting: &mut HashSet<String>) -> Found {
        let Some(candidates) = self.modules.get(module) else {
            return match standard_module(module, name) {
                Some(true) => Found::Standard,
                Some(false) => Found::Absent,
                None => Found::Unknown,
            };
        };
        let [m] = candidates.as_slice() else { return Found::Unknown };
        if !visiting.insert(module.to_string()) {
            return Found::Absent;
        }
        let e = &m.entities;
        let public = strings(&e["public"]).iter().any(|n| n == name);
        let private = strings(&e["private"]).iter().any(|n| n == name);
        let default_private = e["defaultPrivate"].as_bool().unwrap_or(false);
        let visible = public || (!private && !default_private);
        let found = if !visible {
            Found::Absent
        } else if let Some(ids) = m.types.get(name).filter(|_| want_type) {
            match ids.as_slice() {
                [id] => Found::Type(*id),
                _ => Found::Unknown,
            }
        } else if let Some(ids) = m.procedures.get(name) {
            // CPP alternatives (`#ifdef … #else`) define one name twice: neither is provable.
            match ids.as_slice() {
                [id] => Found::Procedure(*id),
                _ => Found::Unknown,
            }
        } else if strings(&e["generics"]).iter().any(|n| n == name) {
            Found::Generic
        } else if strings(&e["data"]).iter().any(|n| n == name) || strings(&e["types"]).iter().any(|n| n == name) {
            Found::Data
        } else if strings(&e["externals"]).iter().any(|n| n == name) {
            Found::External
        } else {
            // Re-exported through the module's own USE statements.
            let mut result = Found::Absent;
            for use_ in e["uses"].as_array().into_iter().flatten() {
                let Some(remote) = provides(use_, name) else { continue };
                let inner = self.exported_as(use_["module"].as_str().unwrap_or(""), &remote, want_type, visiting);
                match inner {
                    Found::Absent => {}
                    Found::Unknown => result = Found::Unknown,
                    decided => {
                        result = decided;
                        break;
                    }
                }
            }
            if result == Found::Absent && e["includes"].as_u64().unwrap_or(0) > 0 {
                Found::Unknown
            } else {
                result
            }
        };
        visiting.remove(module);
        found
    }
}

/// the USE names `local` in its ONLY list or as the local name of a rename.
fn explicitly_binds(use_: &Value, local: &str) -> bool {
    use_["only"].as_array().is_some_and(|only| only.iter().any(|n| n.as_str() == Some(local)))
        || use_["renames"].as_array().is_some_and(|r| r.iter().any(|p| p[0].as_str() == Some(local)))
}

/// the base type a lookup chain of `fortran_extends_steps` denotes. Per scope (innermost first):
/// an explicit ONLY/rename binding decides; else exactly one type among the scope's USEs (the same entity through
/// several modules counts once) and no unknown export; a local type ends the chain; all absent: the next scope.
fn resolve_base(tables: &Tables, name: &str, steps: &[Value], by_type_location: &HashMap<(i64, String), NodeId>) -> Result<NodeId, &'static str> {
    let mut index = 0;
    while index < steps.len() {
        let scope = steps[index]["scope"].as_u64();
        let mut found: HashSet<NodeId> = HashSet::new();
        let mut unknown = false;
        let mut other = false;
        while index < steps.len() && steps[index]["scope"].as_u64() == scope {
            let step = &steps[index];
            index += 1;
            if step.get("include").is_some() {
                unknown = true;
            } else if let Some(local) = step.get("localType") {
                let key = (local["line"].as_i64().unwrap_or(0), local["name"].as_str().unwrap_or("").to_string());
                return match (found.is_empty() && !unknown, by_type_location.get(&key)) {
                    (true, Some(id)) => Ok(*id),
                    (false, _) => Err("unknown_scope"),
                    _ => Err("not_found"),
                };
            } else if let Some(use_) = step.get("use") {
                let remote = provides(use_, name).unwrap_or_else(|| name.to_string());
                match tables.exported_as(use_["module"].as_str().unwrap_or(""), &remote, true, &mut HashSet::new()) {
                    Found::Type(id) if explicitly_binds(use_, name) => return Ok(id),
                    Found::Type(id) => {
                        found.insert(id);
                    }
                    Found::Unknown => unknown = true,
                    Found::Absent => {}
                    _ => other = true,
                }
            }
        }
        match (found.len(), unknown || other) {
            (1, false) => return Ok(*found.iter().next().unwrap()),
            (0, false) => continue,
            (n, _) if n > 1 => return Err("ambiguous"),
            _ => return Err("unknown_scope"),
        }
    }
    Err("not_found")
}

/// a declaration without a body (an interface body).
fn is_signature(node: &codegraph::Node) -> bool {
    node.properties.get_bool("is_signature") == Some(true)
}

pub(super) fn resolve(graph: &mut CodeGraph) {
    let fortran = |n: &codegraph::Node| n.properties.get_string("language") == Some("fortran");
    if !graph.iter_nodes().any(|(_, n)| fortran(n) && n.node_type == NodeType::CodeFile) {
        return;
    }
    let mut children: HashMap<NodeId, Vec<NodeId>> = HashMap::new();
    for (_, edge) in graph.iter_edges() {
        if edge.edge_type == EdgeType::Contains {
            children.entry(edge.source_id).or_default().push(edge.target_id);
        }
    }
    let mut tables = Tables { modules: HashMap::new() };
    // (name, kind) → external procedures; (path, name, line) → procedure.
    let mut externals: HashMap<(String, String), Vec<NodeId>> = HashMap::new();
    let mut by_location: HashMap<(String, String, i64), NodeId> = HashMap::new();
    for (id, node) in graph.iter_nodes() {
        if !fortran(node) {
            continue;
        }
        let p = &node.properties;
        // interface bodies are declarations, never call targets.
        if is_signature(node) {
            continue;
        }
        let (Some(kind), Some(name)) = (p.get_string("fortran_kind"), p.get_string("fortran_name")) else { continue };
        if node.node_type == NodeType::Function {
            by_location.insert((p.get_string("path").unwrap_or("").to_string(), name.to_string(), p.get_int("line_start").unwrap_or(0)), id);
            if p.get_string("fortran_scope") == Some("external") && matches!(kind, "subroutine" | "function") {
                externals.entry((name.to_string(), kind.to_string())).or_default().push(id);
            }
        }
        if kind == "module" {
            let entities: Value = p.get_string("fortran_entities").and_then(|s| serde_json::from_str(s).ok()).unwrap_or(Value::Null);
            let mut procedures: HashMap<String, Vec<NodeId>> = HashMap::new();
            let mut types: HashMap<String, Vec<NodeId>> = HashMap::new();
            for child in children.get(&id).into_iter().flatten() {
                if let Some(c) = graph.get_node(*child).ok().filter(|c| !is_signature(c)) {
                    let Some(n) = c.properties.get_string("fortran_name") else { continue };
                    // derived types and generic interfaces are not procedures.
                    match (c.node_type, c.properties.get_string("fortran_kind")) {
                        (NodeType::Function, _) => procedures.entry(n.to_string()).or_default().push(*child),
                        (NodeType::Class, Some("type")) => types.entry(n.to_string()).or_default().push(*child),
                        _ => {}
                    }
                }
            }
            tables.modules.entry(name.to_string()).or_default().push(Module { entities, procedures, types });
        }
    }

    // `Extends` to a base type of another file (rebuilt on every run: idempotent).
    let stale: Vec<_> = graph
        .iter_edges()
        .filter(|(_, e)| e.edge_type == EdgeType::Extends && e.properties.get_string("resolver") == Some("fortran_type_use_v1"))
        .map(|(id, _)| id)
        .collect();
    for id in stale {
        let _ = graph.delete_edge(id);
    }
    let mut by_type_location: HashMap<(String, i64, String), NodeId> = HashMap::new();
    let mut pending = Vec::new();
    for (id, node) in graph.iter_nodes().filter(|(_, n)| fortran(n) && n.node_type == NodeType::Class) {
        let p = &node.properties;
        if p.get_string("fortran_kind") != Some("type") {
            continue;
        }
        let path = p.get_string("path").unwrap_or("").to_string();
        by_type_location.insert((path.clone(), p.get_int("line_start").unwrap_or(0), p.get_string("fortran_name").unwrap_or("").to_string()), id);
        if let (Some(base), Some(steps)) = (p.get_string("fortran_extends"), p.get_string("fortran_extends_steps")) {
            pending.push((id, path, base.to_string(), serde_json::from_str::<Vec<Value>>(steps).unwrap_or_default()));
        }
    }
    for (id, path, base, steps) in pending {
        let local: HashMap<(i64, String), NodeId> = by_type_location
            .iter()
            .filter(|((p, _, _), _)| *p == path)
            .map(|((_, line, name), id)| ((*line, name.clone()), *id))
            .collect();
        if let Ok(target) = resolve_base(&tables, &base, &steps, &local) {
            let props = PropertyMap::new()
                .with("resolver", "fortran_type_use_v1")
                .with("resolved_by", "fortran_type_use_v1")
                .with("resolution_status", "resolved_static");
            let _ = graph.add_edge(id, target, EdgeType::Extends, props);
        }
    }

    members(graph, &tables, &by_type_location);

    let callers: Vec<NodeId> = graph
        .iter_nodes()
        .filter(|(_, n)| fortran(n) && n.properties.get_string("unresolved_call_sites").is_some())
        .map(|(id, _)| id)
        .collect();
    for caller in callers {
        let node = graph.get_node(caller).unwrap().clone();
        let path = node.properties.get_string("path").unwrap_or("").to_string();
        let sites: Vec<Value> = serde_json::from_str(node.properties.get_string("unresolved_call_sites").unwrap()).unwrap_or_default();
        let total = sites.len();
        let mut remaining = Vec::new();
        let mut changed = false;
        for mut site in sites {
            let chain = site["generic"].as_array().cloned();
            if site["reason"].as_str() != Some("scope") && (chain.is_none() || site["reason"].as_str() != Some("generic")) {
                remaining.push(site);
                continue;
            }
            let name = site["callee"].as_str().unwrap_or("").to_string();
            let kind = site["kind"].as_str().unwrap_or("").to_string();
            let wanted = if kind == "call" { "subroutine" } else { "function" };
            let kind_of = |id: NodeId| graph.get_node(id).ok().and_then(|n| n.properties.get_string("fortran_kind").map(str::to_string));
            let mut unknown = false;
            // the scopes (unit index) whose USE/INCLUDE made the lookup unknown.
            let mut unknown_scopes: HashSet<Option<u64>> = HashSet::new();
            let mut outcome: Result<(NodeId, &str), String> = Err(if kind == "operator" { "generic" } else { "not_found" }.into());
            let mut data = false;
            let mut global: Option<bool> = None;
            for step in site["steps"].as_array().cloned().unwrap_or_default() {
                if step.get("include").is_some() {
                    unknown = true;
                    unknown_scopes.insert(step["scope"].as_u64());
                } else if let Some(use_) = step.get("use") {
                    let remote = provides(use_, &name).unwrap_or_else(|| name.clone());
                    // `use m, only: x` / `x => y` binds `x` in its scope; an earlier USE of
                    // unknown exports in the same scope cannot also provide it (valid Fortran forbids the clash).
                    let explicit = explicitly_binds(use_, &name)
                        && unknown_scopes.iter().all(|scope| scope.is_some() && *scope == step["scope"].as_u64());
                    match tables.exported(use_["module"].as_str().unwrap_or(""), &remote, &mut HashSet::new()) {
                        Found::Procedure(id) if !unknown || explicit => {
                            outcome = if kind == "value" || kind_of(id).as_deref() == Some(wanted) { Ok((id, "fortran_use_v1")) } else { Err("kind_mismatch".into()) };
                            break;
                        }
                        Found::Procedure(_) => {
                            outcome = Err("unknown_scope".into());
                            break;
                        }
                        Found::Data => {
                            data = true;
                            break;
                        }
                        Found::Generic => {
                            outcome = Err("generic".into());
                            break;
                        }
                        Found::Standard => {
                            outcome = Err("standard_module".into());
                            break;
                        }
                        Found::External => {
                            global = Some(true);
                            break;
                        }
                        Found::Type(_) => {
                            data = true;
                            break;
                        }
                        Found::Unknown => {
                            unknown = true;
                            unknown_scopes.insert(step["scope"].as_u64());
                        }
                        Found::Absent => {}
                    }
                } else if let Some(local) = step.get("local") {
                    outcome = if unknown {
                        Err("unknown_scope".into())
                    } else {
                        let key = (path.clone(), local["name"].as_str().unwrap_or("").to_string(), local["line"].as_i64().unwrap_or(0));
                        by_location.get(&key).map(|id| (*id, "fortran_host_scope_v1")).ok_or_else(|| "not_found".to_string())
                    };
                    break;
                } else if let Some(reason) = step.get("stop") {
                    outcome = Err(if unknown { "unknown_scope".into() } else { reason.as_str().unwrap_or("stop").to_string() });
                    break;
                } else if let Some(g) = step.get("global") {
                    global = Some(g["declared"].as_bool().unwrap_or(false));
                    break;
                }
            }
            if let Some(declared) = global {
                outcome = if unknown {
                    Err("unknown_scope".into())
                } else if !declared && INTRINSICS.contains(&name.as_str()) {
                    Err("intrinsic".into())
                } else {
                    let subroutine = || externals.get(&(name.clone(), "subroutine".to_string())).filter(|_| kind == "value");
                    match externals.get(&(name.clone(), wanted.to_string())).or_else(subroutine).map(Vec::as_slice) {
                        Some([id]) => Ok((*id, "fortran_external_v1")),
                        Some([_, _, ..]) => Err("ambiguous".into()),
                        _ => Err("not_found".into()),
                    }
                };
            }
            // the specific procedure of a generic, by the written types of the arguments
            let is_generic = site["reason"] == "generic" || outcome.as_ref().is_err_and(|e| e == "generic");
            if let (true, Some(chain)) = (is_generic, chain) {
                let mut found: Vec<NodeId> = Vec::new();
                let mut complete = true;
                for step in &chain {
                    if let Some(use_) = step.get("use") {
                        let remote = if kind == "operator" { name.clone() } else { provides(use_, &name).unwrap_or_else(|| name.clone()) };
                        complete &= tables.specifics(use_["module"].as_str().unwrap_or(""), &remote, &mut found, &mut HashSet::new());
                    } else if let Some(list) = step["specifics"].as_array() {
                        for p in list {
                            match by_location.get(&(path.clone(), p[0].as_str().unwrap_or("").to_string(), p[1].as_i64().unwrap_or(-1))) {
                                Some(id) if !found.contains(id) => found.push(*id),
                                Some(_) => {}
                                None => complete = false,
                            }
                        }
                    } else {
                        complete = false;
                    }
                }
                let types: Vec<Vec<String>> = found.iter().map(|id| graph.get_node(*id).ok().and_then(|n| n.properties.get_string_list_compat("fortran_dummies")).unwrap_or_default()).collect();
                outcome = match codegraph_fortran::model::select_specific(&strings(&site["argTypes"]), &types, complete && !found.is_empty()) {
                    Some(i) => Ok((found[i], "fortran_generic_v1")),
                    None => Err("generic".into()),
                };
            }
            if data && kind == "function" {
                // A use-associated array or constructor: not a call site.
                changed = true;
                continue;
            }
            match outcome {
                Ok((callee, resolver)) => {
                    let mut props = PropertyMap::new()
                        .with("resolver_evidence_version", 1i64)
                        .with("resolution_status", "resolved_static")
                        .with("resolver", resolver)
                        .with("resolved_by", resolver)
                        .with("is_direct", "true")
                        .with("call_site_kind", kind.clone())
                        .with("call_site_callee", name.clone())
                        .with("call_site_id", site["callSiteId"].as_str().unwrap_or("").to_owned());
                    for (source, destination) in [("line", "call_site_line"), ("column", "call_site_column"), ("startByte", "call_site_start_byte"), ("endByte", "call_site_end_byte")] {
                        if let Some(value) = site[source].as_i64() {
                            props = props.with(destination, value);
                        }
                    }
                    let _ = graph.add_edge(caller, callee, EdgeType::Calls, props);
                    changed = true;
                }
                Err(reason) => {
                    site["reason"] = Value::String(if data { "data".into() } else { reason });
                    changed = true;
                    remaining.push(site);
                }
            }
        }
        if !changed && remaining.len() == total {
            continue;
        }
        let names: Vec<String> = remaining.iter().filter_map(|s| s["callee"].as_str().map(str::to_owned)).fold(Vec::new(), |mut acc, n| {
            if !acc.contains(&n) {
                acc.push(n);
            }
            acc
        });
        let mut props = node.properties.clone();
        if remaining.is_empty() {
            props = props.with("unresolved_calls", Vec::<String>::new()).with("unresolved_call_sites", "[]");
        } else {
            props = props.with("unresolved_calls", names).with("unresolved_call_sites", serde_json::to_string(&remaining).unwrap());
        }
        let _ = graph.update_node_properties(caller, props);
    }
}

/// `x%a%m(…)` with `x` declared `type(t)` or `class(t)`: the procedure the type binds to `m`, through
/// the components and the extended types. `call x%m` left without a target is an open site (`type_bound`); a reference
/// without `call` that names no bound procedure may be an array component: nothing is recorded.
fn members(graph: &mut CodeGraph, tables: &Tables, by_type_location: &HashMap<(String, i64, String), NodeId>) {
    let stale: Vec<_> = graph.iter_edges()
        .filter(|(_, e)| e.edge_type == EdgeType::Calls && e.properties.get_string("resolver") == Some("fortran_type_bound_v1")).map(|(id, _)| id).collect();
    for id in stale {
        let _ = graph.delete_edge(id);
    }
    let mut parts: HashMap<NodeId, (String, Value)> = HashMap::new();
    let mut hosts: HashMap<NodeId, NodeId> = HashMap::new();
    let mut procedures: HashMap<(NodeId, String), Vec<NodeId>> = HashMap::new();
    let mut bases: HashMap<NodeId, Vec<NodeId>> = HashMap::new();
    let mut callers = Vec::new();
    for (id, node) in graph.iter_nodes().filter(|(_, n)| n.properties.get_string("language") == Some("fortran")) {
        let p = &node.properties;
        if p.get_string("fortran_kind") == Some("type") {
            let own = p.get_string("fortran_type_parts").and_then(|s| serde_json::from_str(s).ok()).unwrap_or(Value::Null);
            parts.insert(id, (p.get_string("path").unwrap_or("").to_owned(), own));
        }
        if let Some(refs) = p.get_string("fortran_member_refs").and_then(|s| serde_json::from_str::<Vec<Value>>(s).ok()) {
            callers.push((id, p.get_string("path").unwrap_or("").to_owned(), refs));
        }
    }
    if callers.is_empty() {
        return;
    }
    for (_, edge) in graph.iter_edges() {
        match edge.edge_type {
            EdgeType::Contains if parts.contains_key(&edge.target_id) => {
                hosts.insert(edge.target_id, edge.source_id);
            }
            EdgeType::Contains => {
                if let Some(name) = graph.get_node(edge.target_id).ok().filter(|n| n.node_type == NodeType::Function && !is_signature(n)).and_then(|n| n.properties.get_string("fortran_name").map(str::to_owned)) {
                    procedures.entry((edge.source_id, name)).or_default().push(edge.target_id);
                }
            }
            EdgeType::Extends if parts.contains_key(&edge.source_id) => bases.entry(edge.source_id).or_default().push(edge.target_id),
            _ => {}
        }
    }
    let type_of = |path: &str, reference: &Value| -> Option<NodeId> {
        let name = reference["name"].as_str()?;
        if let Some(line) = reference["line"].as_i64() {
            return by_type_location.get(&(path.to_owned(), line, name.to_owned())).copied();
        }
        let steps = reference["steps"].as_array()?;
        let local: HashMap<(i64, String), NodeId> = by_type_location.iter().filter(|((p, _, n), _)| p == path && n == name).map(|((_, l, n), id)| ((*l, n.clone()), *id)).collect();
        resolve_base(tables, name, steps, &local).ok()
    };
    // the type and the types it extends, nearest first
    let lineage = |t: NodeId| {
        let mut out = vec![t];
        while let Some([base]) = out.last().and_then(|l| bases.get(l)).map(Vec::as_slice) {
            if out.contains(base) {
                break;
            }
            out.push(*base);
        }
        out
    };
    let bound = |t: NodeId, name: &str| -> Option<NodeId> {
        for owner in lineage(t) {
            let (_, own) = parts.get(&owner)?;
            let procedure = |n: &str| own["procedures"].as_array()?.iter().find(|p| p[0].as_str() == Some(n)).map(|p| p[1].as_str().map(str::to_owned));
            let found = match procedure(name) {
                Some(target) => target,
                // a generic with one specific procedure; more are told apart by the arguments
                None => match own["generics"].as_array().into_iter().flatten().find(|g| g[0].as_str() == Some(name)) {
                    Some(g) => match g[1].as_array().map(Vec::as_slice) {
                        Some([only]) => procedure(only.as_str()?)?,
                        _ => return None,
                    },
                    None => continue,
                },
            };
            let list = procedures.get(&(*hosts.get(&owner)?, found?))?;
            return if let [id] = list[..] { Some(id) } else { None };
        }
        None
    };
    let component = |t: NodeId, name: &str| -> Option<NodeId> {
        let all = lineage(t);
        // an extended type has a component of the name of its parent
        if let Some(parent) = all.iter().skip(1).find(|p| graph.get_node(**p).ok().is_some_and(|n| n.properties.get_string("fortran_name") == Some(name))) {
            return Some(*parent);
        }
        all.into_iter().find_map(|owner| {
            let (path, own) = parts.get(&owner)?;
            let c = own["components"].as_array()?.iter().find(|c| c[0].as_str() == Some(name))?;
            Some(type_of(path, &c[1]))
        })?
    };
    let mut edges = Vec::new();
    let mut open: Vec<(NodeId, Vec<Value>)> = Vec::new();
    for (caller, path, refs) in callers {
        let mut left = Vec::new();
        for r in refs {
            let names: Vec<String> = strings(&r["names"]);
            let Some((name, rest)) = names.split_last() else { continue };
            let target = type_of(&path, &r["type"]).and_then(|t| rest.iter().skip(1).try_fold(t, |t, c| component(t, c))).and_then(|t| bound(t, name));
            let (line, start) = (r["line"].as_i64().unwrap_or(0), r["startByte"].as_i64().unwrap_or(0));
            let id = format!("{path}:{line}:{start}");
            match target {
                Some(target) => edges.push((caller, target, PropertyMap::new()
                    .with("resolver_evidence_version", 1i64)
                    .with("resolution_status", "resolved_static")
                    .with("resolver", "fortran_type_bound_v1")
                    .with("resolved_by", "fortran_type_bound")
                    .with("is_direct", "true")
                    .with("call_site_kind", r["kind"].as_str().unwrap_or("").to_owned())
                    .with("call_site_callee", names.join("%"))
                    .with("call_site_id", id)
                    .with("call_site_line", line)
                    .with("call_site_start_byte", start)
                    .with("call_site_end_byte", r["endByte"].as_i64().unwrap_or(0)))),
                None if r["kind"] == "call" => left.push(serde_json::json!({"callSiteId": id, "callee": names.join("%"), "rawCallee": name, "kind": "call", "line": line,
                    "startByte": start, "endByte": r["endByte"], "isDirect": true, "resolutionStatus": "unresolved", "reason": "type_bound"})),
                None => {}
            }
        }
        open.push((caller, left));
    }
    for (caller, target, props) in edges {
        let _ = graph.add_edge(caller, target, EdgeType::Calls, props);
    }
    for (caller, left) in open {
        let Ok(node) = graph.get_node(caller) else { continue };
        let before: Vec<Value> = node.properties.get_string("unresolved_call_sites").and_then(|s| serde_json::from_str(s).ok()).unwrap_or_default();
        let mut sites: Vec<Value> = before.iter().filter(|s| s["reason"] != "type_bound").cloned().collect();
        sites.extend(left);
        if sites == before {
            continue;
        }
        let mut names: Vec<String> = Vec::new();
        for callee in sites.iter().filter_map(|s| s["callee"].as_str()) {
            if !names.iter().any(|n| n == callee) {
                names.push(callee.to_owned());
            }
        }
        let props = node.properties.clone().with("unresolved_call_sites", serde_json::to_string(&sites).unwrap_or_default()).with("unresolved_calls", names);
        let _ = graph.update_node_properties(caller, props);
    }
}
