//! What a `let` binds, what its value is and where an expression starts: the
//! shapes the swallow checks read (an ignoring pattern, a local binding by
//! name, a call at any depth, the span of an expression's leftmost token,
//! found by following the left operand down to a leaf; only the leaf kinds
//! rustfmt puts first need a case, anything else prints the node's tokens).

use proc_macro2::Span;
use quote::ToTokens as _;
use syn::visit::Visit;

/// Whether a `let` pattern binds nothing used: `_`, `_name`, `_: T`.
pub(super) fn ignores_binding(pattern: &syn::Pat) -> bool {
    match pattern {
        syn::Pat::Wild(_) => true,
        syn::Pat::Ident(ident) => ident.ident.to_string().starts_with('_'),
        syn::Pat::Type(typed) => ignores_binding(&typed.pat),
        _ => false,
    }
}

/// The value `expr` evaluates to, without the parentheses, invisible groups
/// and blocks around it: `(r)`, `{ r }` and `{ let n = 1; r }` are `r`.
pub(super) fn value_of(expr: &syn::Expr) -> &syn::Expr {
    match expr {
        syn::Expr::Paren(inner) => value_of(&inner.expr),
        syn::Expr::Group(inner) => value_of(&inner.expr),
        syn::Expr::Block(block) => match block.block.stmts.last() {
            Some(syn::Stmt::Expr(tail, None)) => value_of(tail),
            _ => expr,
        },
        _ => expr,
    }
}

/// Whether `block` does nothing: no statements, or only `()`, `;` and
/// blocks that again do nothing.
pub(super) fn is_empty_block(block: &syn::Block) -> bool {
    block.stmts.iter().all(|stmt| match stmt {
        syn::Stmt::Expr(expr, _) => does_nothing(expr),
        _ => false,
    })
}

fn does_nothing(expr: &syn::Expr) -> bool {
    match expr {
        syn::Expr::Tuple(tuple) => tuple.elems.is_empty(),
        // syn reads a lone `;` as an empty verbatim expression statement.
        syn::Expr::Verbatim(tokens) => tokens.is_empty(),
        syn::Expr::Paren(inner) => does_nothing(&inner.expr),
        syn::Expr::Group(inner) => does_nothing(&inner.expr),
        syn::Expr::Block(block) => block.label.is_none() && is_empty_block(&block.block),
        _ => false,
    }
}

/// Whether `expr` is a local binding by name: one lowercase path segment
/// (constants and statics are upper case).
pub(super) fn is_local_binding(expr: &syn::Expr) -> bool {
    let syn::Expr::Path(path) = value_of(expr) else {
        return false;
    };
    path.qself.is_none()
        && path.path.get_ident().is_some_and(|ident| {
            ident
                .to_string()
                .starts_with(|c: char| c.is_lowercase() || c == '_')
        })
}

/// The local a method chain starts from: `m` in `m.and_then(f).map(g)`.
pub(super) fn chain_root(expr: &syn::Expr) -> Option<&syn::Ident> {
    match value_of(expr) {
        syn::Expr::MethodCall(call) => chain_root(&call.receiver),
        syn::Expr::Path(path) if path.qself.is_none() => path.path.get_ident(),
        _ => None,
    }
}

/// Whether `expr` calls something (a call, method call, or macro), at any
/// depth: what `let _ = …` and `drop(…)` must not discard.
pub(super) fn has_call(expr: &syn::Expr) -> bool {
    struct Calls(bool);
    impl<'ast> Visit<'ast> for Calls {
        fn visit_expr(&mut self, expr: &'ast syn::Expr) {
            match expr {
                syn::Expr::Call(_) | syn::Expr::MethodCall(_) | syn::Expr::Macro(_) => {
                    self.0 = true;
                }
                // A closure's body runs later; defining one discards nothing.
                syn::Expr::Closure(_) => {}
                _ => syn::visit::visit_expr(self, expr),
            }
        }
    }
    let mut calls = Calls(false);
    calls.visit_expr(expr);
    calls.0
}

/// The span of the first token of `expr`.
pub(super) fn first_span(expr: &syn::Expr) -> Span {
    match expr {
        syn::Expr::MethodCall(call) => first_span(&call.receiver),
        syn::Expr::Call(call) => first_span(&call.func),
        syn::Expr::Field(field) => first_span(&field.base),
        syn::Expr::Try(t) => first_span(&t.expr),
        syn::Expr::Await(a) => first_span(&a.base),
        syn::Expr::Index(i) => first_span(&i.expr),
        syn::Expr::Cast(c) => first_span(&c.expr),
        syn::Expr::Binary(b) => first_span(&b.left),
        syn::Expr::Assign(a) => first_span(&a.left),
        syn::Expr::Path(path) if path.qself.is_none() => path_span(&path.path),
        syn::Expr::Macro(mac) => path_span(&mac.mac.path),
        syn::Expr::Lit(lit) => lit.lit.span(),
        syn::Expr::Match(m) => m.match_token.span,
        syn::Expr::If(i) => i.if_token.span,
        syn::Expr::Let(l) => l.let_token.span,
        syn::Expr::Return(r) => r.return_token.span,
        syn::Expr::Reference(r) => r.and_token.span,
        syn::Expr::Paren(p) => p.paren_token.span.open(),
        syn::Expr::Tuple(t) => t.paren_token.span.open(),
        syn::Expr::Array(a) => a.bracket_token.span.open(),
        syn::Expr::Infer(i) => i.underscore_token.span,
        other => other
            .to_token_stream()
            .into_iter()
            .next()
            .map_or_else(Span::call_site, |tree| tree.span()),
    }
}

/// The span of the first token of `path`.
pub(super) fn path_span(path: &syn::Path) -> Span {
    match (&path.leading_colon, path.segments.first()) {
        (Some(colon), _) => colon.spans[0],
        (None, Some(segment)) => segment.ident.span(),
        (None, None) => Span::call_site(),
    }
}
