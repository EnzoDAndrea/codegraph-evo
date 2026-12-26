// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Adds a source_text module and re-exports its comment and
//   embedding-text helpers.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

pub mod class;
pub mod function;
mod source_text;
pub mod module;
pub mod trait_;

pub use class::{ClassEntity, Field};
pub use source_text::{body_prefix_of_lines, leading_comment, with_embedding_text, CommentSyntax};
pub use function::{
    truncate_at_char_boundary, truncate_body_prefix, FunctionEntity, Parameter,
    BODY_PREFIX_MAX_CHARS,
};
pub use module::ModuleEntity;
pub use trait_::TraitEntity;
