// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! the platform of a form inside the
//! reader conditionals `#?(…)`/`#?@(…)` of a `.cljc` file.

/// One reader conditional around a form: the key of the branch holding it and the keys written before that branch.
pub type Branch = (String, Vec<String>);

/// A form with these branches (outermost first) is read for platform `p` when, in every conditional, its branch is
/// the first one matching `p` (the key `p` or `:default`).
pub fn active(branches: &[Branch], p: &str) -> bool {
    branches.iter().all(|(key, before)| !before.iter().any(|k| k == p || k == "default") && (key == p || key == "default"))
}

/// The platform of a site: the innermost branch key that is not `:default`, else the file's (`.clj` → `clj`,
/// `.cljs` → `cljs`); `None` for common `.cljc` code.
pub fn of_site(branches: &[Branch], path: &str) -> Option<String> {
    if let Some((key, _)) = branches.iter().rev().find(|(key, _)| key != "default") {
        return Some(key.clone());
    }
    if path.ends_with(".clj") {
        Some("clj".to_owned())
    } else if path.ends_with(".cljs") {
        Some("cljs".to_owned())
    } else {
        None
    }
}

/// The branches of a `clojure_reader_branches` property.
pub fn parse(json: Option<&str>) -> Vec<Branch> {
    json.and_then(|j| serde_json::from_str(j).ok()).unwrap_or_default()
}
