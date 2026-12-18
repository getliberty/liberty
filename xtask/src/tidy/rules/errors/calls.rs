//! Method and function calls that drop an error: an error handler that
//! ignores its argument (`|_|`) or is `drop`, a `Result` defaulted away, and
//! the `drop`/`forget` functions.

use syn::visit::Visit;

use super::catch_all::{Ignored, bound_param, ignores};
use super::exprs::value_of;

/// Methods whose first argument receives the error. The flag: whether a
/// plain `|_|` counts only with a unit body (`map_err(|_| E)` maps the error
/// to another one; clippy `map_err_ignore` asks to keep the cause).
const ERROR_HANDLERS: &[(&str, bool)] = &[
    ("unwrap_or_else", false),
    ("map_or_else", false),
    ("or_else", false),
    ("map_err", true),
];

/// Methods that replace a failure with a default value.
const DEFAULTS: &[&str] = &["unwrap_or", "unwrap_or_default", "map_or"];

/// Fallible calls whose `Result` must not be defaulted away: functions (by
/// their last path segment, and `env::var`) and methods of these names …
const RESULT_FUNCTIONS: &[&str] = &[
    "from_str_radix",
    "read_to_string",
    "from_str",
    "try_from",
    "read_dir",
    "from_slice",
];
/// … `str::parse` (as a method or `str::parse(s)`; another type's `parse`
/// function is its own parser, whose result may be a typed outcome) …
const PARSE: &str = "parse";
/// … and argument-less methods.
const RESULT_METHODS: &[&str] = &["output", "try_into", "metadata"];

/// Functions that discard their argument.
const DISCARDS: &[&str] = &["drop", "forget"];

/// What a method call does to its error, if it drops it.
pub(super) fn dropped_by(call: &syn::ExprMethodCall) -> Option<&'static str> {
    let method = call.method.to_string();
    let first = call.args.first();
    if let Some(&(_, unit_only)) = ERROR_HANDLERS.iter().find(|(m, _)| *m == method) {
        if let Some(syn::Expr::Closure(closure)) = first {
            let ignored = closure.inputs.first().and_then(ignores);
            let unit = is_unit(&closure.body);
            let drops = match ignored {
                Some(Ignored::Named) => true,
                Some(Ignored::Wild) => !unit_only || unit,
                None => false,
            };
            if drops {
                return Some("a closure ignores the error (`|_|`)");
            }
        }
        if first.is_some_and(is_discard_path) {
            return Some("`drop` as the error handler discards the error");
        }
    }
    (defaults(call) && yields_result(&call.receiver)).then_some(DEFAULTED)
}

/// What replacing a failure with a default does.
pub(super) const DEFAULTED: &str = "a failed parse/read/conversion is replaced by a default";

/// Whether `call` replaces a failure with a default value.
pub(super) fn defaults(call: &syn::ExprMethodCall) -> bool {
    DEFAULTS.contains(&call.method.to_string().as_str())
}

/// Whether the value of `expr` still holds a `Result` (or the `Option` of
/// an unpropagated `.ok()`), read along its receiver chain only: the value a
/// `let` binds. `f().ok().map(g)` does; `f().ok()?.map(g)` and `f(|x|
/// x.parse())` do not.
pub(super) fn chain_holds_result(expr: &syn::Expr) -> bool {
    match value_of(expr) {
        syn::Expr::MethodCall(call) => {
            is_fallible_method(call) || chain_holds_result(&call.receiver)
        }
        syn::Expr::Call(call) => is_fallible_call(call),
        _ => false,
    }
}

/// Whether the method call `call` returns a `Result` (or `.ok()`'s `Option`).
fn is_fallible_method(call: &syn::ExprMethodCall) -> bool {
    let method = call.method.to_string();
    method == PARSE
        || RESULT_FUNCTIONS.contains(&method.as_str())
        || (call.args.is_empty() && (RESULT_METHODS.contains(&method.as_str()) || method == "ok"))
}

/// Whether the function call `call` returns a `Result`.
fn is_fallible_call(call: &syn::ExprCall) -> bool {
    let syn::Expr::Path(path) = &*call.func else {
        return false;
    };
    let segments: Vec<String> = path
        .path
        .segments
        .iter()
        .map(|s| s.ident.to_string())
        .collect();
    let last = segments.last().map(String::as_str);
    let env_var = segments.ends_with(&["env".to_owned(), "var".to_owned()]);
    let str_parse = segments.ends_with(&["str".to_owned(), PARSE.to_owned()])
        || (segments == [PARSE] && path.qself.as_ref().is_some_and(is_str_qself));
    env_var || str_parse || last.is_some_and(|l| RESULT_FUNCTIONS.contains(&l))
}

/// The name an error handler's closure binds to the error (`.map_err(|e| …)`).
pub(super) fn handler_param(call: &syn::ExprMethodCall) -> Option<String> {
    let method = call.method.to_string();
    if !ERROR_HANDLERS.iter().any(|(m, _)| *m == method) {
        return None;
    }
    let Some(syn::Expr::Closure(closure)) = call.args.first() else {
        return None;
    };
    bound_param(closure.inputs.first()?)
}

/// Whether `expr` is the path of `drop` or `forget` (`drop`, `mem::drop`,
/// `std::mem::forget`, `core::mem::drop`).
pub(super) fn is_discard_path(expr: &syn::Expr) -> bool {
    let syn::Expr::Path(path) = expr else {
        return false;
    };
    let segments: Vec<String> = path
        .path
        .segments
        .iter()
        .map(|s| s.ident.to_string())
        .collect();
    let names: Vec<&str> = segments.iter().map(String::as_str).collect();
    match names.as_slice() {
        [name] | ["mem", name] | ["std" | "core", "mem", name] => DISCARDS.contains(name),
        _ => false,
    }
}

/// Whether a qualified self (`<str>::`, `<&str>::`, `<&'a str>::`) is `str`.
fn is_str_qself(qself: &syn::QSelf) -> bool {
    let mut ty = &*qself.ty;
    while let syn::Type::Reference(reference) = ty {
        ty = &reference.elem;
    }
    matches!(ty, syn::Type::Path(path) if path.qself.is_none() && path.path.is_ident("str"))
}

/// Whether `body` is `()` or `{}`.
fn is_unit(body: &syn::Expr) -> bool {
    match body {
        syn::Expr::Tuple(tuple) => tuple.elems.is_empty(),
        syn::Expr::Block(block) => block.block.stmts.is_empty(),
        _ => false,
    }
}

/// Whether the receiver chain `receiver` holds a `Result`: a known fallible
/// call, or `.ok()` whose `Option` is not propagated with `?`.
fn yields_result(receiver: &syn::Expr) -> bool {
    let mut finder = ResultSource { found: false };
    finder.visit_expr(receiver);
    finder.found
}

struct ResultSource {
    found: bool,
}

impl<'ast> Visit<'ast> for ResultSource {
    fn visit_expr(&mut self, expr: &'ast syn::Expr) {
        if self.found {
            return;
        }
        match expr {
            // `x.ok()?` propagates the absence: look at `x` only.
            syn::Expr::Try(t) => match &*t.expr {
                syn::Expr::MethodCall(ok) if ok.method == "ok" && ok.args.is_empty() => {
                    self.visit_expr(&ok.receiver);
                }
                inner => self.visit_expr(inner),
            },
            syn::Expr::MethodCall(call) if is_fallible_method(call) => self.found = true,
            syn::Expr::Call(call) if is_fallible_call(call) => self.found = true,
            _ => syn::visit::visit_expr(self, expr),
        }
    }
}
