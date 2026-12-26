// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! the names the supertypes and the packages outside the repository declare, for Scala, Swift, Dart, PHP and
//! Ruby. A name found in the repository keeps its link under a supertype or a wildcard import that is not there, unless
//! the lists say that this one declares the name too. A list only opens calls: a name too many costs a link, one that
//! is missing leaves the link the repository gives.
//!
//! `outside_names/<language>.txt`, generated from the libraries its first line names:
//! `C <type>|<supertypes>|<members and nested types>` (`H` when written by hand), `P <package or object>||<what a wildcard import brings>`.
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

struct Entry {
    name: &'static str,
    supers: &'static str,
    members: &'static str,
    /// written by hand: some of its members may not be here
    partial: bool,
}

#[derive(Default)]
struct Names {
    /// by the last segment of the name
    types: HashMap<&'static str, Vec<Entry>>,
    packages: HashMap<&'static str, &'static str>,
}

const LANGUAGES: [(&str, &str); 5] = [
    ("scala", include_str!("outside_names/scala.txt")),
    ("swift", include_str!("outside_names/swift.txt")),
    ("dart", include_str!("outside_names/dart.txt")),
    ("php", include_str!("outside_names/php.txt")),
    ("ruby", include_str!("outside_names/ruby.txt")),
];

/// The last segment of a qualified name, whatever separates them.
fn simple(name: &str) -> &str {
    name.rsplit(['.', '\\', ':']).next().unwrap_or(name)
}

fn names(language: &str) -> Option<&'static Names> {
    static ALL: [OnceLock<Names>; 5] = [const { OnceLock::new() }; 5];
    let i = LANGUAGES.iter().position(|(l, _)| *l == language)?;
    Some(ALL[i].get_or_init(|| {
        let mut out = Names::default();
        for line in LANGUAGES[i].1.lines() {
            let Some((kind, rest)) = line.split_once(' ') else { continue };
            let mut parts = rest.splitn(3, '|');
            let (Some(name), Some(supers), Some(members)) = (parts.next(), parts.next(), parts.next()) else { continue };
            match kind {
                "C" | "H" => out.types.entry(simple(name)).or_default().push(Entry { name, supers, members, partial: kind == "H" }),
                "P" => _ = out.packages.insert(name, members),
                _ => {}
            }
        }
        out
    }))
}

/// The types a written name may be: the exact ones, else those it ends; type arguments are left out.
fn entries(all: &'static Names, written: &str) -> Vec<&'static Entry> {
    let written = written.split(['<', '[', '(']).next().unwrap_or("").trim().trim_start_matches("::").trim_start_matches('\\').trim_start_matches("_root_.");
    let known: Vec<&Entry> = all.types.get(simple(written)).into_iter().flatten().collect();
    let exact: Vec<&Entry> = known.iter().copied().filter(|e| e.name == written).collect();
    if !exact.is_empty() {
        return exact;
    }
    known.into_iter().filter(|e| e.name.strip_suffix(written).is_some_and(|before| before.ends_with(['.', '\\', ':']))).collect()
}

/// A class of the frameworks of Apple that the list does not have: what a view, or any object, has.
fn framework(language: &str, written: &str) -> Option<&'static str> {
    let of = |prefixes: &[&str]| prefixes.iter().any(|p| written.strip_prefix(p).is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_uppercase())));
    if language != "swift" {
        None
    } else if of(&["UI"]) {
        Some("UIControl")
    } else if of(&["NS"]) {
        Some("NSControl")
    } else if of(&["AV", "CA", "CL", "CN", "CP", "EK", "GK", "HK", "MF", "MK", "MP", "MTK", "PH", "PK", "SC", "SF", "SK", "TV", "VN", "WK", "XC"]) {
        Some("NSObject")
    } else {
        None
    }
}

fn found(language: &str, written: &str) -> Vec<&'static Entry> {
    let Some(all) = names(language) else { return Vec::new() };
    let known = entries(all, written);
    match framework(language, written) {
        Some(general) if known.is_empty() => entries(all, general),
        _ => known,
    }
}

/// The type is of a framework no source or library of which is at hand (UIKit, AppKit, SwiftUI): it may have names the list
/// does not.
pub(crate) fn listed(language: &str, written: &str) -> bool {
    found(language, written).iter().any(|e| e.partial)
}

/// The type, or one above it, has a member or a nested type with this name.
pub(crate) fn declares(language: &str, written: &str, name: &str) -> bool {
    let mut stack = found(language, written);
    let mut seen = HashSet::new();
    while let Some(e) = stack.pop() {
        if !seen.insert(e.name) {
            continue;
        }
        // a method of PHP has no case
        if e.members.split(' ').any(|m| m == name || language == "php" && m.eq_ignore_ascii_case(name)) {
            return true;
        }
        stack.extend(e.supers.split(' ').filter(|s| !s.is_empty()).flat_map(|s| names(language).map(|all| entries(all, s)).unwrap_or_default()));
    }
    false
}

/// A wildcard import of the package or of the object brings the name.
pub(crate) fn package_declares(language: &str, path: &str, name: &str) -> bool {
    let path = path.strip_prefix("_root_.").unwrap_or(path);
    let Some(all) = names(language) else { return false };
    [path.to_owned(), format!("scala.{path}")].iter().filter_map(|p| all.packages.get(p.as_str())).any(|members| members.split(' ').any(|m| m == name))
        // the members of an object, or the nested types of a class
        || path.rsplit('.').next().is_some_and(|last| last.starts_with(|c: char| c.is_ascii_uppercase())) && declares(language, path, name)
}
