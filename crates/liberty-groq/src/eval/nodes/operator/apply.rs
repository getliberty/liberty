//! Binary, logical, range and `match` operators: their operands, the
//! charge for what each reads and builds ([`cost`]), then its semantics.

use super::Site;
use super::member::{hashable, member, probe_shared};
use super::operand::operand;

use crate::Error;
use crate::eval::charge::{self as cost, compared_bytes};
use crate::eval::{Evaluator, Scope};
use crate::ir::Node;
use crate::semantics::{
    LogicOp, MatchPattern, MatchRules, Operator, RangeEnd, in_range, logical, short_circuit,
};
use crate::source::DocumentSource;
use crate::value::Value;

/// `left op right`, its operands read in place where they exist
/// (`operand`): charged before it is applied (`cost::binary`); `in` on
/// an array is charged as it runs (`member`), which remembers the arrays
/// this `in` meets by the right operand's node.
#[inline]
pub(crate) fn binary<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    op: Operator,
    left: &Node,
    right: &Node,
    scope: &Scope<'_>,
) -> Result<Value, Error> {
    let site = hashable(right);
    let left = operand(ev, left, scope)?;
    if let (Some(equality), Some(site)) = (op.membership(), site)
        && let Some(probe) = probe_shared(ev, equality, right, site)
    {
        return probe.contains(ev, &left).map(Value::Bool);
    }
    let right = operand(ev, right, scope)?;
    apply_at(ev, op, &left, &right, site)
}

/// `left op right` of evaluated operands, `right` the value of
/// `right_node`: charged and probed as [`binary`] charges and probes it
/// (`eval::join` evaluates a term's operands itself).
#[inline]
pub(crate) fn apply<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    op: Operator,
    left: &Value,
    (right, right_node): (&Value, &Node),
) -> Result<Value, Error> {
    apply_at(ev, op, left, right, hashable(right_node))
}

#[inline]
fn apply_at<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    op: Operator,
    left: &Value,
    right: &Value,
    site: Option<Site>,
) -> Result<Value, Error> {
    if let Some(written) = op.binary_op()
        && cost::costs(written, left, right)
    {
        if let (Some(equality), Value::Array(items)) = (op.membership(), right) {
            return member(ev, equality, left, items, site);
        }
        cost::binary(ev, written, left, right)?;
    }
    Ok(op.apply(left, right))
}

/// `&&` / `||`: the right side is evaluated only when the left does not
/// decide the result.
pub(crate) fn logic<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    op: LogicOp,
    left: &Node,
    right: &Node,
    scope: &Scope<'_>,
) -> Result<Value, Error> {
    let left = operand(ev, left, scope)?;
    if let Some(decided) = short_circuit(op, &left) {
        return Ok(decided);
    }
    let right = operand(ev, right, scope)?;
    Ok(logical(op, &left, &right))
}

/// `base in lo..hi`: two comparisons, charged by the bytes they read.
pub(crate) fn range<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    (base, lo, hi): (&Node, &Node, &Node),
    end: RangeEnd,
    scope: &Scope<'_>,
) -> Result<Value, Error> {
    let value = operand(ev, base, scope)?;
    let lo = operand(ev, lo, scope)?;
    let hi = operand(ev, hi, scope)?;
    ev.read(compared_bytes(&value, &lo).saturating_add(compared_bytes(&value, &hi)))?;
    Ok(in_range(&value, &lo, &hi, end))
}

/// `text match pattern`, its comparisons paid to the step budget as they
/// run (SEC-15).
#[inline(never)]
pub(crate) fn text_match<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    text: &Node,
    pattern: &Node,
    compiled: Option<&MatchPattern>,
    rules: MatchRules,
    scope: &Scope<'_>,
) -> Result<Value, Error> {
    let text = ev.eval(text, scope)?;
    if let Some(compiled) = compiled.or_else(|| ev.param_match(pattern, rules)) {
        return rules.apply_metered(compiled, &text, &mut ev.meter());
    }
    let pattern = ev.eval(pattern, scope)?;
    rules.text_match_metered(&text, &pattern, &mut ev.meter())
}
