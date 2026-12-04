//! Lowering function and pipe calls: resolution through the function table,
//! arity, mode and call-site checks (groq-js `parser.ts` `func_call`,
//! `pipecall`).

use super::{LexicalScope, Lowerer, custom, select, selector};
use crate::functions::GlobalFunc;
use crate::ir::{
    CallSite, Func, FuncSpec, Node, NodeKind, namespace_exists, resolve, resolve_pipe,
};
use crate::pipe::{PipeArg, PipeFunc};
use crate::syntax::ast::{Expr, ExprKind, FuncCall};
use crate::{Error, Mode, ValidationKind};

/// The namespace of calls written without one.
const GLOBAL: &str = "global";

/// `name(args)` / `ns::name(args)`.
pub(crate) fn call(lw: &mut Lowerer<'_>, call: &FuncCall) -> Result<Node, Error> {
    let namespace = call.namespace.as_ref().map_or(GLOBAL, |ns| &*ns.name);
    let name = &*call.name.name;
    let decls = lw.decls;
    if let Some(decl) = decls
        .iter()
        .find(|decl| &*decl.namespace.name == namespace && &*decl.name.name == name)
    {
        return custom::inline(lw, decl, call);
    }
    let spec = resolve(namespace, name).filter(|spec| spec.exists_in(lw.version));
    if spec.is_some_and(|spec| spec.func == Func::Global(GlobalFunc::Select)) {
        return select::lower(lw, call);
    }
    let args = arguments(lw, spec, &call.args)?;
    let Some(spec) = spec else {
        let (kind, span) = match &call.namespace {
            Some(ns) if !namespace_exists(namespace) => (ValidationKind::UnknownNamespace, ns.span),
            _ => (ValidationKind::UnknownFunction, call.name.span),
        };
        return Err(Error::validation(kind, span));
    };
    if let Some(key) = spec.context {
        // groq-js: `before()`/`after()` exist only in delta mode.
        if lw.mode != Mode::Delta {
            return Err(Error::validation(
                ValidationKind::UnknownFunction,
                call.name.span,
            ));
        }
        check_arity(spec, args.len(), call)?;
        return Ok(Node::new(NodeKind::Context(key), call.span));
    }
    if spec.site == CallSite::ScoreOnly && !lw.in_score {
        return Err(Error::validation(
            ValidationKind::BoostOutsideScore,
            call.span,
        ));
    }
    check_arity(spec, args.len(), call)?;
    if spec.mode.is_some_and(|mode| mode != lw.mode) {
        return Err(Error::validation(
            ValidationKind::FunctionNotInMode,
            call.name.span,
        ));
    }
    Ok(Node::new(
        NodeKind::Call {
            func: spec.func_in(lw.version),
            args: args.into(),
            prepared: None,
        },
        call.span,
    ))
}

/// `base | name(args)`: only global pipe functions; `asc`/`desc` only in
/// `order()`; `boost()` only in `score()`.
pub(crate) fn pipe(lw: &mut Lowerer<'_>, base: &Expr, call: &FuncCall) -> Result<Node, Error> {
    let base = lw.expr(base)?;
    if let Some(ns) = call.namespace.as_ref().filter(|ns| &*ns.name != GLOBAL) {
        return Err(Error::validation(ValidationKind::UnknownNamespace, ns.span));
    }
    let spec = resolve_pipe(&call.name.name);
    let func = spec.map(|spec| spec.func.in_version(lw.version));
    if func == Some(PipeFunc::Score) && !can_be_scored(&base) {
        return Err(Error::validation(
            ValidationKind::ScoreBaseNotCollection,
            call.span,
        ));
    }
    let outer_in_score = lw.in_score;
    lw.in_score |= func == Some(PipeFunc::Score);
    let args: Result<Vec<PipeArg>, Error> = lw.within(LexicalScope::Filter, |lw| {
        call.args
            .iter()
            .map(|arg| pipe_arg(lw, arg, func))
            .collect()
    });
    lw.in_score = outer_in_score;
    let args = args?;
    let Some(spec) = spec else {
        return Err(Error::validation(
            ValidationKind::UnknownFunction,
            call.name.span,
        ));
    };
    if !spec.arity.accepts(args.len()) {
        return Err(Error::validation(
            ValidationKind::Arity {
                expected: spec.arity,
                got: args.len(),
            },
            call.span,
        ));
    }
    Ok(Node::new(
        NodeKind::Pipe {
            base: Box::new(base),
            func: spec.func.in_version(lw.version),
            args: args.into(),
        },
        call.span,
    ))
}

/// Whether `base | score(…)` is legal. The hosted engine rejects a single
/// element or a projection as the base (`*[0]`, `*{foo}`) although `groq-js`
/// and the GROQ spec accept them; only those shapes are refused, so a base the
/// hosted engine might accept (`$param`, an attribute) stays valid.
const fn can_be_scored(base: &Node) -> bool {
    !matches!(
        base.kind,
        NodeKind::ElementAccess { .. }
            | NodeKind::Projection { .. }
            | NodeKind::Map { .. }
            | NodeKind::FlatMap { .. }
    )
}

fn pipe_arg(lw: &mut Lowerer<'_>, arg: &Expr, func: Option<PipeFunc>) -> Result<PipeArg, Error> {
    match &arg.kind {
        ExprKind::Order { dir, base } if matches!(func, Some(PipeFunc::Order(_))) => {
            let base = lw.expr(base)?;
            Ok(PipeArg::Ordered(base, *dir))
        }
        _ => lw.expr(arg).map(PipeArg::Expr),
    }
}

/// The arguments, the selector argument of `diff::`/`delta::` functions
/// lowered as a selector.
fn arguments(
    lw: &mut Lowerer<'_>,
    spec: Option<&FuncSpec>,
    args: &[Expr],
) -> Result<Vec<Node>, Error> {
    let selector_arg = spec.and_then(|spec| spec.selector_arg).map(usize::from);
    args.iter()
        .enumerate()
        .map(|(index, arg)| {
            if Some(index) == selector_arg {
                selector::lower(lw, arg)
            } else {
                lw.expr(arg)
            }
        })
        .collect()
}

fn check_arity(spec: &FuncSpec, got: usize, call: &FuncCall) -> Result<(), Error> {
    if spec.arity.accepts(got) {
        Ok(())
    } else {
        Err(Error::validation(
            ValidationKind::Arity {
                expected: spec.arity,
                got,
            },
            call.span,
        ))
    }
}
