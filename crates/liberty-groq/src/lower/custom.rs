//! Custom functions (`fn ns::name($p) = body;`), inlined at each call with
//! their argument substituted for `$p` (groq-js `parser.ts`
//! `mapCustomFunction`, `createFunctionDeclarationBuilder`, and `walk.ts`
//! `walkValidateCustomFunction`).
//!
//! A body is a projection of the parameter: `$p{…}`, `$p->{…}`, `$p[]{…}` or
//! `$p[]->{…}` (`parser.ts:964-1014`). The parameter appears only there, so
//! the argument, lowered once in the caller's scope, is moved into that one
//! place: the projection's base is evaluated in the caller's scope too.
//! Calls inside the body are lowered like any other call, so they go
//! through the function table and its arity check.

use super::Lowerer;
use crate::ir::{Arity, Node};
use crate::syntax::Span;
use crate::syntax::ast::{EntryKind, Expr, ExprKind, FuncCall, FuncDecl, ObjectEntry};
use crate::{Error, Invariant, LimitExceeded, ParseOptions, ValidationKind};

/// Inlining state carried by the [`Lowerer`]: the functions being inlined,
/// innermost last, each with its argument until the body takes it.
#[derive(Debug, Default)]
pub(crate) struct Inlining {
    frames: Vec<Frame>,
    /// Source bytes of the bodies inlined so far.
    inlined_bytes: u32,
}

#[derive(Debug)]
struct Frame {
    /// Index into [`Lowerer::decls`].
    decl: usize,
    argument: Option<Node>,
}

/// Lowers a call of the custom function `decl`: its arguments in the
/// caller's scope, then its body with `$p` bound to the one argument.
pub(crate) fn inline(
    lw: &mut Lowerer<'_>,
    decl: &FuncDecl,
    call: &FuncCall,
) -> Result<Node, Error> {
    let mut args = lw.exprs(&call.args)?.into_vec();
    let index = lw
        .decls
        .iter()
        .position(|known| std::ptr::eq(known, decl))
        .ok_or_else(|| Error::internal(Invariant::UnknownCustomFunction, call.span))?;
    // groq-js checks recursion when it reads the declaration, before arity.
    if lw.inlining.frames.iter().any(|frame| frame.decl == index) {
        return Err(Error::validation(
            ValidationKind::CustomRecursion,
            call.span,
        ));
    }
    let (Some(argument), true) = (args.pop(), args.is_empty()) else {
        return Err(Error::validation(
            ValidationKind::Arity {
                expected: Arity::Exact(1),
                got: call.args.len(),
            },
            call.span,
        ));
    };
    let shape = Shape::of(decl)?;
    if shape.param != &*decl.param.name {
        // groq-js `resolveFunctionParameter`: no argument for this name.
        return Err(Error::validation(
            ValidationKind::UndefinedParameter,
            shape.param_span,
        ));
    }
    expand(lw, index, argument)
}

/// Checks every declaration as groq-js `validateCustomFunctions` does
/// (`parser.ts:1120-1134`): its body shape and rules, and everything its
/// body calls, even when the query never calls it. Each body is lowered
/// with a placeholder argument by a scratch lowerer, so query parameters
/// used only by uncalled functions are not required by `bind`.
///
/// The body rules are checked here once per declaration; inlining a call
/// later only lowers the body.
pub(crate) fn validate(decls: &[FuncDecl], options: &ParseOptions) -> Result<(), Error> {
    // One scratch lowerer for all declarations: the inlined-bytes counter is
    // shared, so `max_inlined_source_bytes` bounds the total, not each
    // declaration.
    let mut scratch = Lowerer::new(options, decls);
    for (index, decl) in decls.iter().enumerate() {
        let shape = Shape::of(decl)?;
        walk_entries(shape.entries, &decl.param.name, shape.level)?;
        let placeholder = Node::new(crate::ir::NodeKind::This, decl.param.span);
        expand(&mut scratch, index, placeholder)?;
    }
    Ok(())
}

/// Inlines the body of `decls[index]` with `argument` for its parameter.
fn expand(lw: &mut Lowerer<'_>, index: usize, argument: Node) -> Result<Node, Error> {
    let decls = lw.decls;
    let decl = decls
        .get(index)
        .ok_or_else(|| Error::internal(Invariant::UnknownCustomFunction, argument.span))?;
    let max_depth = lw.limits.max_depth;
    if !u32::try_from(lw.inlining.frames.len()).is_ok_and(|depth| depth < max_depth) {
        return Err(Error::Limit(LimitExceeded::InlineDepth {
            limit: max_depth,
        }));
    }
    let body_bytes = decl.body.span.end.saturating_sub(decl.body.span.start);
    lw.inlining.inlined_bytes = lw.inlining.inlined_bytes.saturating_add(body_bytes);
    let max_bytes = lw.limits.max_source_bytes;
    if lw.inlining.inlined_bytes > max_bytes {
        return Err(Error::Limit(LimitExceeded::InlineExpansion {
            limit: max_bytes,
        }));
    }
    lw.inlining.frames.push(Frame {
        decl: index,
        argument: Some(argument),
    });
    let body = lw.expr(&decl.body);
    lw.inlining.frames.pop();
    body
}

/// The argument bound to `$name` while inlining a function whose parameter
/// is `$name`; `None` when `$name` is a query parameter. Only the innermost
/// function's parameter is visible (bodies are lexically scoped).
pub(crate) fn parameter(
    lw: &mut Lowerer<'_>,
    name: &str,
    span: Span,
) -> Option<Result<Node, Error>> {
    let decls = lw.decls;
    let frame = lw.inlining.frames.last_mut()?;
    let decl = decls.get(frame.decl)?;
    if &*decl.param.name != name {
        return None;
    }
    Some(
        frame
            .argument
            .take()
            .ok_or_else(|| Error::validation(ValidationKind::CustomParamUsedTwice, span)),
    )
}

/// A body of one of the four accepted forms.
struct Shape<'d> {
    /// The parameter name at the projection's base.
    param: &'d str,
    param_span: Span,
    entries: &'d [ObjectEntry],
    /// The `walk.ts` level of the projection's entries: groq-js walks
    /// `$p{…}`/`$p->{…}` bodies at level 0 and `$p[]{…}`/`$p[]->{…}` bodies
    /// (a projection inside a map) at level 1.
    level: u32,
}

impl<'d> Shape<'d> {
    fn of(decl: &'d FuncDecl) -> Result<Self, Error> {
        // groq-js: "Unexpected function body, must be a projection".
        let wrong = || Error::validation(ValidationKind::CustomBodyShape, decl.body.span);
        let ExprKind::Projection { base, entries } = &decl.body.kind else {
            return Err(wrong());
        };
        let base = match &base.kind {
            ExprKind::Deref { base, attr: None } => base,
            _ => base,
        };
        let (param, level) = match &base.kind {
            ExprKind::ArrayTraversal(inner) => (inner.as_ref(), 1),
            _ => (base.as_ref(), 0),
        };
        let ExprKind::Param(name) = &param.kind else {
            return Err(wrong());
        };
        Ok(Self {
            param: name,
            param_span: param.span,
            entries,
            level,
        })
    }
}

/// groq-js `walkValidateCustomFunction` on the surface AST: the parameter
/// may not appear (`CustomParamUsedTwice`) and `^` may not climb above the
/// body (`CustomParentEscapes`). Projections and filters (brackets) raise
/// the level for their contents; slice bounds are not walked (`walk.ts`
/// treats `Slice` like attribute access).
fn walk(expr: &Expr, param: &str, level: u32) -> Result<(), Error> {
    let same = |e: &Expr| walk(e, param, level);
    match &expr.kind {
        ExprKind::Parent(n) if *n > level => Err(Error::validation(
            ValidationKind::CustomParentEscapes,
            expr.span,
        )),
        ExprKind::Param(name) if &**name == param => Err(Error::validation(
            ValidationKind::CustomParamUsedTwice,
            expr.span,
        )),
        ExprKind::Null
        | ExprKind::Bool(_)
        | ExprKind::Number(_)
        | ExprKind::Str(_)
        | ExprKind::Everything
        | ExprKind::This
        | ExprKind::ThisAttr(_)
        | ExprKind::Parent(_)
        | ExprKind::Param(_) => Ok(()),
        ExprKind::Array(elements) => elements.iter().try_for_each(|element| same(&element.value)),
        ExprKind::Object(entries) => walk_entries(entries, param, level),
        ExprKind::Group(base)
        | ExprKind::Unary { operand: base, .. }
        | ExprKind::Order { base, .. }
        | ExprKind::Attr { base, .. }
        | ExprKind::ArrayTraversal(base)
        | ExprKind::Slice { base, .. }
        | ExprKind::Deref { base, .. } => same(base),
        ExprKind::Tuple(members) => members.iter().try_for_each(same),
        ExprKind::Call(call) => call.args.iter().try_for_each(same),
        ExprKind::PipeCall { base, call } => {
            same(base)?;
            call.args.iter().try_for_each(same)
        }
        ExprKind::Binary { lhs, rhs, .. }
        | ExprKind::Pair {
            cond: lhs,
            value: rhs,
        }
        | ExprKind::Nested {
            base: lhs,
            selector: rhs,
        } => {
            same(lhs)?;
            same(rhs)
        }
        ExprKind::InRange { base, range } => [base, &range.lo, &range.hi]
            .into_iter()
            .try_for_each(|e| same(e)),
        ExprKind::Bracket { base, index } => {
            same(base)?;
            walk(index, param, level + 1)
        }
        ExprKind::Projection { base, entries } => {
            same(base)?;
            walk_entries(entries, param, level + 1)
        }
    }
}

fn walk_entries(entries: &[ObjectEntry], param: &str, level: u32) -> Result<(), Error> {
    entries.iter().try_for_each(|entry| match &entry.kind {
        EntryKind::Implicit(value)
        | EntryKind::Keyed { value, .. }
        | EntryKind::Splat(Some(value)) => walk(value, param, level),
        EntryKind::Splat(None) => Ok(()),
        EntryKind::ConditionalSplat { cond, value } => {
            walk(cond, param, level)?;
            walk(value, param, level)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::validate;
    use crate::syntax;
    use crate::{Error, ParseOptions, ValidationKind};

    fn check(query: &str) -> Result<(), Error> {
        let program = syntax::testing::parse(query).unwrap_or_else(|e| panic!("{query}: {e}"));
        validate(&program.decls, &ParseOptions::default())
    }

    fn kind(query: &str) -> Option<ValidationKind> {
        match check(query) {
            Err(Error::Validation { kind, .. }) => Some(kind),
            _ => None,
        }
    }

    #[test]
    fn validates_functions_the_query_never_calls() {
        assert_eq!(
            kind("fn foo::bar($baz) = $baz[]->{name, $baz}; 1"),
            Some(ValidationKind::CustomParamUsedTwice)
        );
        assert_eq!(
            kind("fn foo::bar($baz) = $baz->{'a': ^.name}; 1"),
            Some(ValidationKind::CustomParentEscapes)
        );
        assert_eq!(
            kind("fn a::f($x) = $x{'y': a::f(@)}; 1"),
            Some(ValidationKind::CustomRecursion)
        );
        assert_eq!(
            kind("fn a::f($x) = $x{'y': nope(@)}; 1"),
            Some(ValidationKind::UnknownFunction)
        );
    }

    #[test]
    fn parent_levels_follow_walk_ts() {
        // Inside a filter or nested projection `^` is allowed once more.
        assert_eq!(kind("fn a::f($x) = $x{'y': *[_type == ^.t]}; 1"), None);
        assert_eq!(kind("fn a::f($x) = $x[]{'y': *[_type == ^.^.t]}; 1"), None);
        assert_eq!(
            kind("fn a::f($x) = $x{'y': *[_type == ^.^.t]}; 1"),
            Some(ValidationKind::CustomParentEscapes)
        );
        assert_eq!(
            kind("fn a::f($x) = $x[]{'y': *[0..1] | order(^.t)}; 1"),
            None
        );
        assert_eq!(
            kind("fn a::f($x) = $x{'y': *[0..1] | order(^.t)}; 1"),
            Some(ValidationKind::CustomParentEscapes)
        );
    }
}
