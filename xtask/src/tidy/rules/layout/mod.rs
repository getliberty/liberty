//! The source-layout rules.
//! - `tree`: names, nesting, directory size and test location;
//! - `size`: each file's size; `fn_length`: each function's length;
//! - `toc`: tables of contents and glob re-exports; `module_map`: the `//!`
//!   map of each table of contents;
//! - `placeholder`: stub files with no items, each naming its owner;
//! - `attributes`: `#[path]` and `#[ignore]` reasons.

mod attributes;
mod fn_length;
mod module_map;
mod placeholder;
mod size;
mod toc;
mod tree;

pub(crate) use attributes::Attributes;
pub(crate) use fn_length::FnLength;
pub(crate) use module_map::ModuleMap;
pub(crate) use placeholder::Placeholder;
pub(crate) use size::FileSize;
pub(crate) use toc::TableOfContents;
pub(crate) use tree::ModuleTree;
