//! Custom function declarations: `fn ns::name($param) = body;` (GROQ spec §12).

use super::cursor::{PResult, Parser};
use crate::syntax::ast::{FuncDecl, Ident};
use crate::syntax::token::Token;

impl Parser<'_> {
    /// Whether the cursor is on a declaration: `fn` followed by a name.
    pub(super) fn at_func_decl(&self) -> bool {
        self.at(&Token::Ident("fn")) && matches!(self.peek_nth(1), Some(Token::Ident(_)))
    }

    pub(super) fn func_decl(&mut self) -> PResult<FuncDecl> {
        let start = self.bump();
        let (namespace, ns_span) = self.ident("a namespace after `fn`")?;
        self.expect(&Token::ColonColon, "`::` after the namespace")?;
        let (name, name_span) = self.ident("a function name after `::`")?;
        self.expect(&Token::LParen, "`(` after the function name")?;
        let param = match self.peek() {
            Some(&Token::Param(param)) => Ident::new(param, self.bump()),
            _ => return Err(self.expected("a `$parameter`")),
        };
        self.expect(
            &Token::RParen,
            "`)`; custom functions take exactly one parameter",
        )?;
        self.expect(&Token::Eq, "`=` before the function body")?;
        let body = self.plain_expr()?;
        let end = self.expect(&Token::Semicolon, "`;` after the function body")?;
        Ok(FuncDecl {
            namespace: Ident::new(namespace, ns_span),
            name: Ident::new(name, name_span),
            param,
            body,
            span: start.to(end),
        })
    }
}
