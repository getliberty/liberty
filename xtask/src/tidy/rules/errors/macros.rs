//! Code inside macro calls. A macro's body is only tokens in the AST, so it
//! is parsed here as what most macros take: comma-separated expressions
//! (`format!`, `assert_eq!`, `vec!`), else statements (`vec![x; n]`, block
//! macros). A body that is neither (`tokio::select!`, `matches!`) is
//! searched for the code it holds: every `{ … }` that parses as a block and
//! every `match … { … }` that parses as a match is read. The parsed nodes
//! live only for the call, hence visitors that accept any lifetime.
//!
//! A `macro_rules!` definition is code once expanded: each rule's
//! transcriber is read with its metavariables as plain names (`$e` → `e`,
//! `$( … ),*` → its contents once), then parsed the same way.

use proc_macro2::{Delimiter, TokenStream, TokenTree};
use syn::punctuated::Punctuated;
use syn::visit::Visit;

/// Visits the code in `mac`'s body with `visitor`.
pub(super) fn visit_macro_body<V: for<'x> Visit<'x>>(visitor: &mut V, mac: &syn::Macro) {
    if let Ok(exprs) =
        mac.parse_body_with(Punctuated::<syn::Expr, syn::Token![,]>::parse_terminated)
    {
        for expr in &exprs {
            visitor.visit_expr(expr);
        }
        return;
    }
    if let Ok(stmts) = mac.parse_body_with(syn::Block::parse_within) {
        for stmt in &stmts {
            visitor.visit_stmt(stmt);
        }
        return;
    }
    search(visitor, mac.tokens.clone());
}

/// Visits the transcriber of every rule of the `macro_rules!` `mac`.
pub(super) fn visit_macro_rules<V: for<'x> Visit<'x>>(visitor: &mut V, mac: &syn::Macro) {
    let trees: Vec<TokenTree> = mac.tokens.clone().into_iter().collect();
    for (at, tree) in trees.iter().enumerate() {
        let is_punct = |t: Option<&TokenTree>, c: char| matches!(t, Some(TokenTree::Punct(p)) if p.as_char() == c);
        let arrow =
            is_punct(Some(tree), '>') && is_punct(at.checked_sub(1).map(|b| &trees[b]), '=');
        let Some(TokenTree::Group(body)) = trees.get(at + 1).filter(|_| arrow) else {
            continue;
        };
        let stream = without_metavariables(body.stream());
        if let Ok(stmts) = syn::parse::Parser::parse2(syn::Block::parse_within, stream.clone()) {
            for stmt in &stmts {
                visitor.visit_stmt(stmt);
            }
        } else {
            // Not statements (an expression list, an item list): search it.
            search(visitor, stream);
        }
    }
}

/// `stream` with `$name` as `name` and each `$( … ) sep? op` repetition as
/// its contents, once.
fn without_metavariables(stream: TokenStream) -> TokenStream {
    let trees: Vec<TokenTree> = stream.into_iter().collect();
    let is_op = |t: Option<&TokenTree>| matches!(t, Some(TokenTree::Punct(p)) if matches!(p.as_char(), '*' | '+' | '?'));
    let mut out = Vec::with_capacity(trees.len());
    let mut at = 0;
    while at < trees.len() {
        let dollar = matches!(&trees[at], TokenTree::Punct(p) if p.as_char() == '$');
        match (dollar, trees.get(at + 1)) {
            (true, Some(TokenTree::Ident(name))) => {
                out.push(TokenTree::Ident(name.clone()));
                at += 2;
            }
            (true, Some(TokenTree::Group(group)))
                if group.delimiter() == Delimiter::Parenthesis =>
            {
                out.extend(without_metavariables(group.stream()));
                at += 2;
                if is_op(trees.get(at)) {
                    at += 1;
                } else if is_op(trees.get(at + 1)) {
                    at += 2;
                }
            }
            _ => {
                out.push(match &trees[at] {
                    TokenTree::Group(group) => {
                        let mut inner = proc_macro2::Group::new(
                            group.delimiter(),
                            without_metavariables(group.stream()),
                        );
                        inner.set_span(group.span());
                        TokenTree::Group(inner)
                    }
                    other => other.clone(),
                });
                at += 1;
            }
        }
    }
    out.into_iter().collect()
}

/// Reads the blocks and `match` expressions in `stream`.
fn search<V: for<'x> Visit<'x>>(visitor: &mut V, stream: TokenStream) {
    let trees: Vec<TokenTree> = stream.into_iter().collect();
    let mut at = 0;
    while at < trees.len() {
        match &trees[at] {
            TokenTree::Ident(ident) if ident == "match" => {
                let end = trees[at..].iter().position(
                    |t| matches!(t, TokenTree::Group(g) if g.delimiter() == Delimiter::Brace),
                );
                if let Some(end) = end {
                    let tokens: TokenStream = trees[at..=at + end].iter().cloned().collect();
                    if let Ok(expr) = syn::parse2::<syn::Expr>(tokens) {
                        visitor.visit_expr(&expr);
                        at += end + 1;
                        continue;
                    }
                }
            }
            TokenTree::Group(group) => {
                let parsed = (group.delimiter() == Delimiter::Brace)
                    .then(|| syn::parse2::<syn::Block>(TokenTree::Group(group.clone()).into()))
                    .and_then(Result::ok);
                match parsed {
                    Some(block) => visitor.visit_block(&block),
                    None => search(visitor, group.stream()),
                }
            }
            _ => {}
        }
        at += 1;
    }
}
