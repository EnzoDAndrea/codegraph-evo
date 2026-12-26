// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Adds model and ts_objc modules, removes visitor, and adds
//   tree_sitter_language() and has_objc_syntax() for detecting Objective-C headers.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Objective-C parser for CodeGraph

mod extractor;
mod mapper;
mod parser_impl;
pub mod model;
pub mod ts_objc;

pub use parser_impl::ObjcParser;

/// the grammar the common type-flow pass of the server re-parses these sources with.
pub fn tree_sitter_language() -> tree_sitter::Language {
    ts_objc::language()
}


/// GitHub Linguist's heuristic for `.h` files (checked before the
/// C++ one): a line starting with an Objective-C directive (`@interface`, `@class`,
/// `@protocol`, `@property`, `@end`, `@synchronised`, `@selector`, `@implementation`) or
/// an `#import` of a `.h` file.
pub fn has_objc_syntax(source: &str) -> bool {
    const DIRECTIVES: [&str; 8] = ["interface", "class", "protocol", "property", "end", "synchronised", "selector", "implementation"];
    source.lines().any(|line| {
        let t = line.trim_start();
        if let Some(rest) = t.strip_prefix('@') {
            return DIRECTIVES.iter().any(|d| {
                rest.strip_prefix(d).is_some_and(|after| !after.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_'))
            });
        }
        if let Some(rest) = t.strip_prefix("#import") {
            // Linguist: `#import\s+.+\.h[">]`
            if rest.starts_with(|c: char| c.is_whitespace()) {
                let r = rest.trim_start();
                let after_first = r.char_indices().nth(1).map(|(i, _)| &r[i..]).unwrap_or("");
                return after_first.contains(".h\"") || after_first.contains(".h>");
            }
        }
        false
    })
}
