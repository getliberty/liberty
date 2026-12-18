//! Whether a match arm body propagates or reports its error, read from the
//! body's tokens (so macro arguments count, and comments and string
//! literals never do): `Err(…)`, `?`, `bail!`, `panic!`, `unreachable!`,
//! `anyhow!`, `error!`, `warn!`, or an error value (`…Error::`, `…Error(…)`,
//! `…Error { … }`).

use proc_macro2::{Delimiter, TokenStream, TokenTree};
use quote::ToTokens as _;

/// Macros whose call propagates, aborts or reports.
const REPORTING_MACROS: &[&str] = &["bail", "panic", "unreachable", "anyhow", "error", "warn"];

/// Whether `body` propagates or reports an error.
pub(super) fn reports(body: &syn::Expr) -> bool {
    stream_reports(body.to_token_stream())
}

fn stream_reports(stream: TokenStream) -> bool {
    let trees: Vec<TokenTree> = stream.into_iter().collect();
    for (at, tree) in trees.iter().enumerate() {
        let next = trees.get(at + 1);
        match tree {
            TokenTree::Punct(punct) if punct.as_char() == '?' => return true,
            TokenTree::Ident(ident) => {
                let name = ident.to_string();
                let called = matches!(next, Some(TokenTree::Group(g)) if g.delimiter() == Delimiter::Parenthesis);
                let bang = matches!(next, Some(TokenTree::Punct(p)) if p.as_char() == '!');
                let error_value = name.ends_with("Error")
                    && match next {
                        Some(TokenTree::Punct(p)) => p.as_char() == ':',
                        Some(TokenTree::Group(g)) => {
                            matches!(g.delimiter(), Delimiter::Parenthesis | Delimiter::Brace)
                        }
                        _ => false,
                    };
                if (name == "Err" && called)
                    || (bang && REPORTING_MACROS.contains(&name.as_str()))
                    || error_value
                {
                    return true;
                }
            }
            TokenTree::Group(group) if stream_reports(group.stream()) => return true,
            _ => {}
        }
    }
    false
}
