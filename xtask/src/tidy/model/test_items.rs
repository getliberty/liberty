//! Test code by attribute: every item (at any depth, including impl items)
//! that carries exactly `#[cfg(test)]` is test code, from its first
//! attribute through its last token. Found on the AST, so neither line
//! layout, raw strings nor comments that look like a test module can move
//! product code out of the rules' sight.

use proc_macro2::Span;
use syn::visit::Visit;

use super::lines::LineIndex;

/// Whether `attr` is exactly the outer attribute `#[cfg(test)]`.
pub(crate) fn is_cfg_test(attr: &syn::Attribute) -> bool {
    let syn::Meta::List(list) = &attr.meta else {
        return false;
    };
    matches!(attr.style, syn::AttrStyle::Outer)
        && list.path.is_ident("cfg")
        && list.tokens.to_string() == "test"
}

/// Whether `attrs` hold `#[cfg(test)]`.
pub(crate) fn has_cfg_test(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(is_cfg_test)
}

/// What a `#[cfg(test)]` item is: `test-switch` lets the attribute gate
/// only modules, functions, impls and structs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TestItemKind {
    /// A `mod`, `fn` (also in an impl), `impl` or `struct`.
    Gateable,
    /// Anything else (`use`, `const`, …).
    Other,
}

/// One `#[cfg(test)]` item.
#[derive(Clone, Copy, Debug)]
pub(crate) struct TestItem {
    pub(crate) first: u32,
    pub(crate) last: u32,
    /// The byte just past its `#[cfg(test)]` attribute, and past its end.
    pub(crate) gated: (usize, usize),
    pub(crate) kind: TestItemKind,
}

/// The `#[cfg(test)]` items of `file`, in source order, none nested in
/// another.
pub(crate) fn test_items(file: &syn::File, lines: &LineIndex) -> Vec<TestItem> {
    let mut finder = Finder {
        lines,
        items: Vec::new(),
    };
    finder.visit_file(file);
    finder.items
}

struct Finder<'a> {
    lines: &'a LineIndex,
    items: Vec<TestItem>,
}

impl Finder<'_> {
    /// Records the item from its first attribute to `end`; `false` when the
    /// item is no test item (so the visitor descends into it).
    fn record(&mut self, attrs: &[syn::Attribute], end: Option<Span>, kind: TestItemKind) -> bool {
        let (Some(first), Some(gate), Some(end)) =
            (attrs.first(), attrs.iter().find(|a| is_cfg_test(a)), end)
        else {
            return false;
        };
        let start = first.pound_token.span.byte_range().start;
        let end = end.byte_range().end.max(start + 1);
        let gated = gate.bracket_token.span.close().byte_range().end;
        self.items.push(TestItem {
            first: self.lines.line_of(start),
            last: self.lines.line_of(end - 1),
            gated: (gated, end),
            kind,
        });
        true
    }
}

impl<'ast> Visit<'ast> for Finder<'_> {
    fn visit_item(&mut self, item: &'ast syn::Item) {
        let kind = match item {
            syn::Item::Mod(_) | syn::Item::Fn(_) | syn::Item::Impl(_) | syn::Item::Struct(_) => {
                TestItemKind::Gateable
            }
            _ => TestItemKind::Other,
        };
        if !self.record(item_attrs(item), item_end(item), kind) {
            syn::visit::visit_item(self, item);
        }
    }

    fn visit_impl_item(&mut self, item: &'ast syn::ImplItem) {
        let (attrs, end, kind) = match item {
            syn::ImplItem::Fn(f) => (
                &f.attrs,
                f.block.brace_token.span.close(),
                TestItemKind::Gateable,
            ),
            syn::ImplItem::Const(c) => (&c.attrs, c.semi_token.span, TestItemKind::Other),
            syn::ImplItem::Type(t) => (&t.attrs, t.semi_token.span, TestItemKind::Other),
            syn::ImplItem::Macro(m) => (
                &m.attrs,
                macro_end(&m.mac, m.semi_token),
                TestItemKind::Other,
            ),
            _ => return syn::visit::visit_impl_item(self, item),
        };
        if !self.record(attrs, Some(end), kind) {
            syn::visit::visit_impl_item(self, item);
        }
    }
}

/// The attributes of `item`.
fn item_attrs(item: &syn::Item) -> &[syn::Attribute] {
    match item {
        syn::Item::Const(i) => &i.attrs,
        syn::Item::Enum(i) => &i.attrs,
        syn::Item::ExternCrate(i) => &i.attrs,
        syn::Item::Fn(i) => &i.attrs,
        syn::Item::ForeignMod(i) => &i.attrs,
        syn::Item::Impl(i) => &i.attrs,
        syn::Item::Macro(i) => &i.attrs,
        syn::Item::Mod(i) => &i.attrs,
        syn::Item::Static(i) => &i.attrs,
        syn::Item::Struct(i) => &i.attrs,
        syn::Item::Trait(i) => &i.attrs,
        syn::Item::TraitAlias(i) => &i.attrs,
        syn::Item::Type(i) => &i.attrs,
        syn::Item::Union(i) => &i.attrs,
        syn::Item::Use(i) => &i.attrs,
        _ => &[],
    }
}

/// The last token of `item`.
fn item_end(item: &syn::Item) -> Option<Span> {
    Some(match item {
        syn::Item::Const(i) => i.semi_token.span,
        syn::Item::Enum(i) => i.brace_token.span.close(),
        syn::Item::ExternCrate(i) => i.semi_token.span,
        syn::Item::Fn(i) => i.block.brace_token.span.close(),
        syn::Item::ForeignMod(i) => i.brace_token.span.close(),
        syn::Item::Impl(i) => i.brace_token.span.close(),
        syn::Item::Macro(i) => macro_end(&i.mac, i.semi_token),
        syn::Item::Mod(i) => match (&i.content, &i.semi) {
            (Some((brace, _)), _) => brace.span.close(),
            (None, Some(semi)) => semi.span,
            (None, None) => return None,
        },
        syn::Item::Static(i) => i.semi_token.span,
        syn::Item::Struct(i) => match (&i.fields, &i.semi_token) {
            (_, Some(semi)) => semi.span,
            (syn::Fields::Named(fields), None) => fields.brace_token.span.close(),
            _ => return None,
        },
        syn::Item::Trait(i) => i.brace_token.span.close(),
        syn::Item::TraitAlias(i) => i.semi_token.span,
        syn::Item::Type(i) => i.semi_token.span,
        syn::Item::Union(i) => i.fields.brace_token.span.close(),
        syn::Item::Use(i) => i.semi_token.span,
        _ => return None,
    })
}

fn macro_end(mac: &syn::Macro, semi: Option<syn::Token![;]>) -> Span {
    semi.map_or_else(|| mac.delimiter.span().close(), |semi| semi.span)
}
