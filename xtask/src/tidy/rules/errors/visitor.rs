//! The AST walk of one file for swallowed errors. It tracks the statement
//! being read (for the `// error-ok:` opt-out range) and the names that hold
//! an error (bound by an `Err(e)` arm, `if let Err(e)`, or an error
//! handler's `|e|`), so that dropping such a name is caught, and the locals
//! that hold a `Result`, so that defaulting one later is caught. Items under
//! `#[cfg(test)]` are skipped; `macro_rules!` transcribers are read.

use std::borrow::Cow;

use proc_macro2::Span;
use syn::visit::Visit;

use super::calls::{DEFAULTED, defaults, dropped_by, handler_param, is_discard_path};
use super::catch_all::{Variants, alternatives, bound_error, catches_all, wrapped};
use super::exprs::{chain_root, first_span, is_empty_block, path_span, value_of};
use super::macros::{visit_macro_body, visit_macro_rules};
use super::reports::reports;
use crate::tidy::model::{RustFile, has_cfg_test};

/// One swallowed error: the line it is reported on, the first line of its
/// statement or expression (the opt-out range), and what it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Problem {
    pub(super) first: u32,
    pub(super) line: u32,
    pub(super) what: Cow<'static, str>,
}

/// Every swallowed error in `file`'s non-test code.
pub(super) fn problems(file: &RustFile, ast: &syn::File) -> Vec<Problem> {
    let mut scan = Scan {
        file,
        variants: Variants::of(ast),
        errors: Vec::new(),
        results: Vec::new(),
        statement: 1,
        problems: Vec::new(),
    };
    scan.visit_file(ast);
    scan.problems
}

pub(super) struct Scan<'a> {
    pub(super) file: &'a RustFile,
    variants: Variants,
    /// Names bound to an error in the scopes being read.
    errors: Vec<String>,
    /// Locals of the function being read that hold a `Result` or the
    /// `Option` of an unpropagated `.ok()` ([`chain_holds_result`]).
    pub(super) results: Vec<String>,
    /// The first line of the statement being read.
    statement: u32,
    problems: Vec<Problem>,
}

impl Scan<'_> {
    fn line(&self, span: Span) -> u32 {
        self.file.index.line_of(span.byte_range().start)
    }

    pub(super) fn report(&mut self, first: Span, at: Span, what: impl Into<Cow<'static, str>>) {
        let first = self.line(first);
        let line = self.line(at);
        self.problems.push(Problem {
            first: first.min(line),
            line,
            what: what.into(),
        });
    }

    pub(super) fn report_at(&mut self, at: Span, what: impl Into<Cow<'static, str>>) {
        self.report(at, at, what);
    }

    /// Whether `expr` is a name currently bound to an error.
    pub(super) fn is_error_name(&self, expr: &syn::Expr) -> bool {
        let syn::Expr::Path(path) = value_of(expr) else {
            return false;
        };
        path.path
            .get_ident()
            .is_some_and(|ident| self.errors.iter().any(|e| ident == e))
    }

    /// Visits `f` with `name` (if any) bound to an error.
    fn with_error(&mut self, name: Option<String>, f: impl FnOnce(&mut Self)) {
        let bound = name.is_some();
        self.errors.extend(name);
        f(self);
        if bound {
            self.errors.pop();
        }
    }
}

impl<'ast> Visit<'ast> for Scan<'_> {
    fn visit_item(&mut self, item: &'ast syn::Item) {
        let test = match item {
            syn::Item::Fn(f) => has_cfg_test(&f.attrs),
            syn::Item::Mod(m) => has_cfg_test(&m.attrs),
            syn::Item::Impl(i) => has_cfg_test(&i.attrs),
            syn::Item::Struct(s) => has_cfg_test(&s.attrs),
            syn::Item::Const(c) => has_cfg_test(&c.attrs),
            syn::Item::Static(s) => has_cfg_test(&s.attrs),
            syn::Item::Enum(e) => has_cfg_test(&e.attrs),
            syn::Item::Trait(t) => has_cfg_test(&t.attrs),
            syn::Item::Macro(m) if m.mac.path.is_ident("macro_rules") => {
                if !has_cfg_test(&m.attrs) {
                    visit_macro_rules(self, &m.mac);
                }
                true
            }
            syn::Item::Macro(m) => has_cfg_test(&m.attrs),
            _ => false,
        };
        if !test {
            syn::visit::visit_item(self, item);
        }
    }

    fn visit_impl_item_fn(&mut self, item: &'ast syn::ImplItemFn) {
        if !has_cfg_test(&item.attrs) {
            let outer = std::mem::take(&mut self.results);
            syn::visit::visit_impl_item_fn(self, item);
            self.results = outer;
        }
    }

    fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
        let outer = std::mem::take(&mut self.results);
        syn::visit::visit_item_fn(self, item);
        self.results = outer;
    }

    fn visit_stmt(&mut self, stmt: &'ast syn::Stmt) {
        let first = match stmt {
            syn::Stmt::Local(local) => Some(local.let_token.span),
            syn::Stmt::Expr(expr, _) => Some(first_span(expr)),
            syn::Stmt::Macro(mac) => Some(path_span(&mac.mac.path)),
            syn::Stmt::Item(_) => None,
        };
        let outer = self.statement;
        if let Some(first) = first {
            self.statement = self.line(first);
        }
        self.statement(stmt);
        syn::visit::visit_stmt(self, stmt);
        self.statement = outer;
    }

    fn visit_expr_match(&mut self, expr: &'ast syn::ExprMatch) {
        self.visit_expr(&expr.expr);
        let has_ok = expr.arms.iter().any(|arm| {
            alternatives(&arm.pat)
                .iter()
                .any(|p| wrapped(p, "Ok").is_some())
        });
        for arm in &expr.arms {
            let cases = alternatives(&arm.pat);
            let err_all = cases.iter().find_map(|p| match p {
                syn::Pat::TupleStruct(t) => {
                    let inner = wrapped(p, "Err")?;
                    let unresolved = self.variants.unresolved(inner);
                    catches_all(inner, &self.variants).then(|| (path_span(&t.path), unresolved))
                }
                _ => None,
            });
            let wild = cases.iter().find_map(|p| match p {
                syn::Pat::Wild(w) if has_ok => Some(w.underscore_token.span),
                _ => None,
            });
            if !reports(&arm.body) {
                if let Some((at, unresolved)) = err_all {
                    let what: Cow<'static, str> = match unresolved {
                        Some(name) => format!(
                            "an `Err({name}(_))` arm drops the error: with globs of an enum and of a module in scope, tidy cannot tell whether `{name}` is a variant, so it reads it as a type; name the variant by its path (`E::{name}(_)`) or import it by name"
                        )
                        .into(),
                        None => "an `Err(_)` arm drops the error".into(),
                    };
                    self.report_at(at, what);
                } else if let Some(at) = wild {
                    self.report_at(at, "a `_` arm of a match on a `Result` drops the error");
                }
            }
            let name = cases.iter().find_map(|p| bound_error(p));
            self.with_error(name, |scan| scan.visit_arm(arm));
        }
    }

    fn visit_expr_if(&mut self, expr: &'ast syn::ExprIf) {
        self.visit_expr(&expr.cond);
        let name = match &*expr.cond {
            syn::Expr::Let(binding) => {
                let catches_err = wrapped(&binding.pat, "Err").is_some();
                if catches_err && is_empty_block(&expr.then_branch) {
                    self.report_at(
                        expr.if_token.span,
                        "an empty `if let Err(…)` body drops the error",
                    );
                }
                bound_error(&binding.pat)
            }
            _ => None,
        };
        self.with_error(name, |scan| scan.visit_block(&expr.then_branch));
        if let Some((_, otherwise)) = &expr.else_branch {
            self.visit_expr(otherwise);
        }
    }

    fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
        if let Some(what) = dropped_by(call) {
            self.report(first_span(&call.receiver), call.method.span(), what);
        } else if defaults(call)
            && chain_root(&call.receiver).is_some_and(|root| self.results.iter().any(|r| root == r))
        {
            self.report(first_span(&call.receiver), call.method.span(), DEFAULTED);
        }
        self.visit_expr(&call.receiver);
        let name = handler_param(call);
        for (at, arg) in call.args.iter().enumerate() {
            let bound = if at == 0 { name.clone() } else { None };
            self.with_error(bound, |scan| scan.visit_expr(arg));
        }
    }

    fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
        if is_discard_path(&call.func) && call.args.iter().any(|a| self.is_error_name(a)) {
            self.report_at(
                first_span(&call.func),
                "`drop`/`forget` of an error discards the error its `Err(…)` arm or closure bound",
            );
        }
        syn::visit::visit_expr_call(self, call);
    }

    fn visit_expr_assign(&mut self, assign: &'ast syn::ExprAssign) {
        if let syn::Expr::Infer(underscore) = &*assign.left {
            self.report_at(
                underscore.underscore_token.span,
                "`_ = …;` discards its result",
            );
        }
        syn::visit::visit_expr_assign(self, assign);
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        visit_macro_body(self, mac);
    }
}
