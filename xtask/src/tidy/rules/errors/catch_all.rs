//! Patterns that bind nothing from an error, judged on the AST.
//!
//! An `Err(<pattern>)` arm catches every error when `<pattern>` binds
//! nothing that could tell errors apart: `_`, `_name`, `ref _name`,
//! `_name @ …`, `..`, and any struct or tuple-struct pattern of a *type*
//! (`Wrapper(_)`, `io::Error { kind: _k, .. }`) whose fields are again
//! catch-alls. A pattern naming an enum *variant* picks one error and is a
//! typed decision: `E::Io(_)`, `Self::Bad { .. }`, or a bare `Io(_)` that the
//! file imports as a variant (`use E::Io;`, `use E::{Io, Parse};`,
//! `use E::*;`). A bare name the file does not import as a variant is a type
//! (a tuple struct, wherever declared), so `Err(Wrapper(_))` is a catch-all.
//! A struct the file declares, or a name it imports from a module
//! (`use crate::x::Wrapper;`), is a type even under an enum glob. When both
//! an enum glob and a module glob (`use super::*;`) are in scope, a bare
//! name neither declared nor imported by name is undecidable without name
//! resolution; it is read as a type (a reported false positive beats a
//! missed swallow) and the finding says why ([`Variants::unresolved`]).

use std::collections::BTreeSet;

use syn::visit::Visit;

/// The names a file imports as enum variants.
#[derive(Debug, Default)]
pub(super) struct Variants {
    names: BTreeSet<String>,
    /// A glob import of an enum (`use E::*`): every bare name may be a variant.
    glob: bool,
    /// A glob import of a module (`use super::*`): a bare name may be a type.
    module_glob: bool,
    /// The structs the file declares and the names it imports from modules:
    /// types, whatever the globs.
    types: BTreeSet<String>,
}

impl Variants {
    /// The variants `file` imports, from every `use` at any depth.
    pub(super) fn of(file: &syn::File) -> Self {
        let mut variants = Self::default();
        variants.visit_file(file);
        variants
    }

    /// What `path` names: an enum variant, a type, or (globs of an enum and
    /// of a module both in scope) a bare name tidy cannot resolve.
    fn resolve(&self, path: &syn::Path) -> Named {
        let segments: Vec<String> = path.segments.iter().map(|s| s.ident.to_string()).collect();
        match segments.as_slice() {
            [.., enum_name, _] if starts_upper(enum_name) => Named::Variant,
            [name] if matches!(name.as_str(), "Some" | "None" | "Ok" | "Err") => Named::Variant,
            [name] if self.types.contains(name) => Named::Type,
            [name] if self.names.contains(name) => Named::Variant,
            [_] if self.glob && self.module_glob => Named::Unresolved,
            [_] if self.glob => Named::Variant,
            _ => Named::Type,
        }
    }

    /// Whether `path` names an enum variant rather than a type; an
    /// unresolved name counts as a type.
    fn names_variant(&self, path: &syn::Path) -> bool {
        self.resolve(path) == Named::Variant
    }

    /// The bare name in the catch-all `pattern` that tidy could not resolve
    /// (and read as a type), for the finding's message.
    pub(super) fn unresolved(&self, pattern: &syn::Pat) -> Option<String> {
        let path = match pattern {
            syn::Pat::TupleStruct(tuple) => &tuple.path,
            syn::Pat::Struct(fields) => &fields.path,
            _ => return None,
        };
        if self.resolve(path) != Named::Unresolved {
            return None;
        }
        path.segments
            .last()
            .map(|segment| segment.ident.to_string())
    }

    fn add(&mut self, parent: Option<&str>, tree: &syn::UseTree) {
        let under_enum = parent.is_some_and(starts_upper);
        match tree {
            syn::UseTree::Path(path) => self.add(Some(&path.ident.to_string()), &path.tree),
            syn::UseTree::Name(name) => {
                let set = if under_enum {
                    &mut self.names
                } else {
                    &mut self.types
                };
                set.insert(name.ident.to_string());
            }
            syn::UseTree::Rename(rename) => {
                let set = if under_enum {
                    &mut self.names
                } else {
                    &mut self.types
                };
                set.insert(rename.rename.to_string());
            }
            syn::UseTree::Glob(_) if under_enum => self.glob = true,
            syn::UseTree::Glob(_) => self.module_glob = true,
            syn::UseTree::Group(group) => {
                for item in &group.items {
                    self.add(parent, item);
                }
            }
        }
    }
}

/// What a pattern's path names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Named {
    Variant,
    Type,
    /// A bare name under globs of both an enum and a module.
    Unresolved,
}

impl<'ast> Visit<'ast> for Variants {
    fn visit_item_use(&mut self, item: &'ast syn::ItemUse) {
        self.add(None, &item.tree);
    }

    fn visit_item_struct(&mut self, item: &'ast syn::ItemStruct) {
        self.types.insert(item.ident.to_string());
    }
}

/// Whether `pattern` matches every value while binding nothing usable.
pub(super) fn catches_all(pattern: &syn::Pat, variants: &Variants) -> bool {
    match pattern {
        syn::Pat::Wild(_) | syn::Pat::Rest(_) => true,
        syn::Pat::Ident(ident) => ident.ident.to_string().starts_with('_'),
        syn::Pat::TupleStruct(tuple) => {
            !variants.names_variant(&tuple.path)
                && tuple.elems.iter().all(|p| catches_all(p, variants))
        }
        syn::Pat::Struct(fields) => {
            !variants.names_variant(&fields.path)
                && fields.fields.iter().all(|f| catches_all(&f.pat, variants))
        }
        syn::Pat::Or(or) => or.cases.iter().any(|p| catches_all(p, variants)),
        syn::Pat::Paren(inner) => catches_all(&inner.pat, variants),
        syn::Pat::Reference(inner) => catches_all(&inner.pat, variants),
        syn::Pat::Type(inner) => catches_all(&inner.pat, variants),
        syn::Pat::Guard(inner) => catches_all(&inner.pat, variants),
        syn::Pat::Tuple(tuple) => tuple.elems.iter().all(|p| catches_all(p, variants)),
        _ => false,
    }
}

/// The patterns of `pattern` without its guard, its or-alternatives split.
pub(super) fn alternatives(pattern: &syn::Pat) -> Vec<&syn::Pat> {
    match pattern {
        syn::Pat::Guard(guard) => alternatives(&guard.pat),
        syn::Pat::Paren(inner) => alternatives(&inner.pat),
        syn::Pat::Or(or) => or.cases.iter().flat_map(alternatives).collect(),
        other => vec![other],
    }
}

/// The inner pattern of `Err(<inner>)`, or of `Ok(<inner>)` for `name = "Ok"`.
pub(super) fn wrapped<'a>(pattern: &'a syn::Pat, name: &str) -> Option<&'a syn::Pat> {
    let syn::Pat::TupleStruct(tuple) = pattern else {
        return None;
    };
    let mut elems = tuple.elems.iter();
    let inner = elems.next()?;
    (tuple.path.is_ident(name) && elems.next().is_none()).then_some(inner)
}

/// The name an `Err(<name>)` (or `Err(ref <name>)`) pattern binds, when the
/// name is used (no `_` prefix).
pub(super) fn bound_error(pattern: &syn::Pat) -> Option<String> {
    let syn::Pat::Ident(ident) = wrapped(pattern, "Err")? else {
        return None;
    };
    let name = ident.ident.to_string();
    (!name.starts_with('_') && ident.subpat.is_none()).then_some(name)
}

/// The name a closure's first parameter binds (`|e|`, `|e: E|`), if used.
pub(super) fn bound_param(pattern: &syn::Pat) -> Option<String> {
    match pattern {
        syn::Pat::Ident(ident) if ident.subpat.is_none() => {
            let name = ident.ident.to_string();
            (!name.starts_with('_')).then_some(name)
        }
        syn::Pat::Type(typed) => bound_param(&typed.pat),
        _ => None,
    }
}

/// Whether a closure parameter ignores its value (`_`, `_name`, `_: T`).
pub(super) fn ignores(pattern: &syn::Pat) -> Option<Ignored> {
    match pattern {
        syn::Pat::Wild(_) => Some(Ignored::Wild),
        syn::Pat::Ident(ident) if ident.ident.to_string().starts_with('_') => Some(Ignored::Named),
        syn::Pat::Type(typed) => ignores(&typed.pat),
        _ => None,
    }
}

/// How a closure parameter ignores its value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Ignored {
    /// `|_|`.
    Wild,
    /// `|_name|`: clippy `map_err_ignore` accepts it, tidy does not.
    Named,
}

fn starts_upper(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_uppercase())
}
