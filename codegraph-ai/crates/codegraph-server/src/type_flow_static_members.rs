// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! the types of the platforms: what they extend and the members they pass on. A name under a supertype
//! that is not in the repository keeps the link the repository gives, unless the platform's own type declares that name: the
//! lists only open calls. They are read from the class files of the JDK and of the Kotlin library and from the assemblies of
//! .NET (`static_lib/*_members.txt`).
use super::Family;
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

struct Type {
    package: &'static str,
    supers: Vec<String>,
    /// `name/1*/3+`: the parameter counts of the methods, `*` when several share one, `+` with a variable parameter.
    members: &'static str,
}

/// Types by simple name.
type Table = HashMap<&'static str, Vec<Type>>;

fn read(text: &'static str) -> Table {
    let mut out: Table = HashMap::new();
    let mut package = "";
    for line in text.lines().filter(|l| !l.starts_with('#')) {
        if let Some(p) = line.strip_prefix('@') {
            package = p;
            continue;
        }
        let (head, members) = line.split_once(':').unwrap_or((line, ""));
        let (name, supers) = head.split_once('<').unwrap_or((head, ""));
        let supers = supers.split(',').filter(|s| !s.is_empty()).map(|s| match s.strip_prefix('.') {
            Some(full) => full.to_owned(),
            None => format!("{package}.{s}"),
        }).collect();
        out.entry(name.rsplit('.').next().unwrap_or(name)).or_default().push(Type { package, supers, members });
    }
    out
}

fn table(f: Family) -> &'static Table {
    static JDK: OnceLock<Table> = OnceLock::new();
    static NET: OnceLock<Table> = OnceLock::new();
    match f {
        Family::CSharp => NET.get_or_init(|| read(include_str!("static_lib/net_members.txt"))),
        _ => JDK.get_or_init(|| read(include_str!("static_lib/jdk_members.txt"))),
    }
}

/// The types a name (simple, or with its package) may stand for.
fn find(f: Family, name: &str) -> impl Iterator<Item = &'static Type> + use<'_> {
    let (package, simple) = name.rsplit_once('.').unwrap_or(("", name));
    table(f).get(simple).into_iter().flatten().filter(move |t| {
        package.is_empty() || package == t.package || package.strip_prefix(t.package).is_some_and(|rest| rest.starts_with('.'))
    })
}

/// A type with all it extends.
fn closure(f: Family, name: &str) -> (Vec<&'static Type>, HashSet<String>) {
    let mut types = Vec::new();
    let mut names = HashSet::new();
    let mut stack = vec![name.to_owned()];
    while let Some(name) = stack.pop() {
        if names.insert(name.clone()) {
            for t in find(f, &name) {
                types.push(t);
                stack.extend(t.supers.iter().cloned());
            }
        }
    }
    (types, names)
}

/// The methods `member` the platform's type `name` declares or inherits, as (parameters, several, variable); None when it has no
/// member of that name, or when it is a type of another library.
pub(super) fn overloads(f: Family, name: &str, member: &str) -> Option<Vec<(usize, bool, bool)>> {
    // Kotlin reads `getName()` as `name`
    let getter = (f == Family::Kotlin).then(|| {
        let mut c = member.chars();
        let rest = c.next().map(|x| x.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default();
        format!("get{rest}")
    });
    let mut out = None;
    for t in closure(f, name).0 {
        for entry in t.members.split(' ') {
            let mut parts = entry.split('/');
            let first = parts.next().unwrap_or("");
            if !first.is_empty() && (first == member || getter.as_deref() == Some(first)) {
                let list: &mut Vec<(usize, bool, bool)> = out.get_or_insert_default();
                list.extend(parts.map(|p| (p.trim_end_matches(['*', '+']).parse().unwrap_or(0), p.contains('*'), p.contains('+'))));
            }
        }
    }
    out
}

/// Whether the platform has a type of that name.
pub(super) fn known(f: Family, name: &str) -> bool {
    find(f, name).next().is_some()
}

/// Whether the platform's type `a` extends its type `b`; None when one of them is not of the platform.
pub(super) fn extends(f: Family, a: &str, b: &str) -> Option<bool> {
    // a simple name may stand for several types: they must agree
    let (from, to): (Vec<_>, Vec<_>) = (find(f, a).collect(), find(f, b).collect());
    let mut out = None;
    for x in from {
        let name = format!("{}.{}", x.package, a.rsplit('.').next().unwrap_or(a));
        let above = closure(f, &name).0;
        for y in &to {
            let this = above.iter().any(|t| std::ptr::eq(*t, *y));
            if out.is_some_and(|o| o != this) {
                return None;
            }
            out = Some(this);
        }
    }
    out
}
