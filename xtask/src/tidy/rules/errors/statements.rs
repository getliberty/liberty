//! The checks on a whole statement: `.ok();`, `drop(<call>);`, and what a
//! `let` discards or binds (a local that holds a `Result` is remembered, so
//! defaulting it later is caught).

use super::calls::{chain_holds_result, is_discard_path};
use super::exprs::{first_span, has_call, ignores_binding, is_local_binding};
use super::visitor::Scan;

impl Scan<'_> {
    /// The checks on a whole statement.
    pub(super) fn statement(&mut self, stmt: &syn::Stmt) {
        match stmt {
            syn::Stmt::Local(local) => self.local(local),
            syn::Stmt::Expr(syn::Expr::MethodCall(call), Some(_))
                if call.method == "ok" && call.args.is_empty() =>
            {
                self.report(
                    first_span(&call.receiver),
                    call.method.span(),
                    "`.ok();` discards a `Result`",
                );
            }
            syn::Stmt::Expr(syn::Expr::Call(call), _) if is_discard_path(&call.func) => {
                let discards_call = call.args.iter().any(has_call);
                if discards_call && !call.args.iter().any(|a| self.is_error_name(a)) {
                    self.report_at(
                        first_span(&call.func),
                        "`drop(<call>);` discards its result",
                    );
                }
            }
            _ => {}
        }
    }

    fn local(&mut self, local: &syn::Local) {
        let Some(init) = &local.init else {
            return;
        };
        if let syn::Pat::Ident(binding) = &local.pat {
            let name = binding.ident.to_string();
            self.results.retain(|held| *held != name);
            if chain_holds_result(&init.expr) {
                self.results.push(name);
            }
        }
        if !ignores_binding(&local.pat) {
            return;
        }
        let at = local.let_token.span;
        if self.is_error_name(&init.expr) {
            self.report_at(
                at,
                "`let _… = <error>` discards the error its `Err(…)` arm or closure bound",
            );
        } else if !matches!(*init.expr, syn::Expr::Try(_)) && has_call(&init.expr) {
            self.report_at(at, "`let _ = <call>` discards its result");
        } else if is_local_binding(&init.expr) {
            // The type is unknown here, so any local may hold a `Result`:
            // discarding a binding by name is reported whatever it holds.
            self.report_at(
                at,
                "`let _… = <binding>` discards a value that may be a `Result`",
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{accepts, rejects};

    /// A `.ok()` reaches its default through `and_then`/`map`/`filter`, also
    /// when the `Option` is first bound to a local (the groq-suite clock read).
    #[test]
    fn follows_ok_through_option_adapters_to_the_default() {
        rejects(&[
            "fn a() { let n = f().ok().and_then(g).unwrap_or(0); }",
            "fn a() { let n = f().ok().map(g).filter(h).unwrap_or_default(); }",
            "fn a() {\n    let m = f().ok().and_then(|e| g(e).ok());\n    m.and_then(h).unwrap_or(E);\n}",
            "fn a() {\n    let m = f().ok();\n    let n = m.map(g).unwrap_or(0);\n}",
        ]);
        accepts(&[
            "fn a() { let n = f().ok()?.and_then(g).unwrap_or(0); }",
            "fn a() {\n    let m = opt();\n    m.and_then(h).unwrap_or(E);\n}",
        ]);
    }
}
