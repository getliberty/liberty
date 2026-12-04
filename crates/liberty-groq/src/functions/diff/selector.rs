//! Evaluating a [`Selector`] against a value: the key paths it selects
//! (groq-js `evaluator/selector.ts` `evaluateSelector`).

use super::key_path::{KeyPath, Segment, value_at};
use crate::Error;
use crate::eval::{Evaluator, Scope};
use crate::ir::Selector;
use crate::source::DocumentSource;
use crate::value::{Value, scalar_values};

/// Appends the paths `selector` selects in `value` to `out`. `scope` is the
/// scope of the `diff::`/`delta::` call: groq-js evaluates selectors in a
/// hidden scope (`scope.createHidden(value)`), whose children hang off the
/// call's scope. O(selected paths × path length), plus one predicate
/// evaluation per element a filter visits.
pub(super) fn paths<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    selector: &Selector,
    value: &Value,
    scope: &Scope<'_>,
    out: &mut Vec<KeyPath>,
) -> Result<(), Error> {
    match selector {
        // Attribute paths do not look at the value (`selector.ts:25-31`).
        Selector::Attribute { base: None, key } => out.push(vec![Segment::Key(key.clone())]),
        Selector::Attribute {
            base: Some(base),
            key,
        } => {
            let start = out.len();
            paths(ev, base, value, scope, out)?;
            for path in &mut out[start..] {
                path.push(Segment::Key(key.clone()));
            }
        }
        Selector::Tuple(members) => {
            for member in members {
                paths(ev, member, value, scope, out)?;
            }
        }
        Selector::ArrayCoerce(base) => {
            for path in base_paths(ev, base, value, scope)? {
                if let Some(Value::Array(items)) = value_at(value, &path) {
                    out.extend((0..items.len()).map(|index| indexed(&path, index)));
                }
            }
        }
        Selector::Filter { base, predicate } => {
            for path in base_paths(ev, base, value, scope)? {
                if let Some(Value::Array(items)) = value_at(value, &path) {
                    for (index, item) in items.iter().enumerate() {
                        if matches(ev, predicate, item, scope)? {
                            out.push(indexed(&path, index));
                        }
                    }
                }
            }
        }
        Selector::Anywhere(predicate) => {
            let mut path = Vec::new();
            anywhere(ev, predicate, value, scope, &mut path, out)?;
        }
        Selector::Nested { base, nested } => {
            for path in base_paths(ev, base, value, scope)? {
                prefixed_nested_paths(ev, (&path, nested), value, scope, out)?;
            }
        }
    }
    Ok(())
}

/// The paths `nested` selects in the value at `prefix` (null when there is
/// none: `fromJS(undefined)`), each prefixed with `prefix`.
fn prefixed_nested_paths<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    (prefix, nested): (&KeyPath, &Selector),
    value: &Value,
    scope: &Scope<'_>,
    out: &mut Vec<KeyPath>,
) -> Result<(), Error> {
    let inner = value_at(value, prefix).unwrap_or(&Value::Null);
    let mut inner_paths = Vec::new();
    nested_paths(ev, nested, inner, scope, &mut inner_paths)?;
    out.extend(inner_paths.into_iter().map(|inner_path| {
        let mut full = prefix.clone();
        full.extend(inner_path);
        full
    }));
    Ok(())
}

/// The nested part of `base.(…)`: groq-js `selector.ts:103-128` handles
/// attributes, array coercions, filters, groups and tuples, and selects
/// nothing for a directly nested `a.(b.(c))`. A directly nested `anywhere`
/// is rejected while lowering, as in groq-js; it would select nothing here.
fn nested_paths<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    nested: &Selector,
    value: &Value,
    scope: &Scope<'_>,
    out: &mut Vec<KeyPath>,
) -> Result<(), Error> {
    match nested {
        Selector::Nested { .. } | Selector::Anywhere(_) => Ok(()),
        Selector::Attribute { .. }
        | Selector::ArrayCoerce(_)
        | Selector::Filter { .. }
        | Selector::Tuple(_) => paths(ev, nested, value, scope, out),
    }
}

/// groq-js `anywhere` (`selector.ts:113-138`): arrays are walked by index;
/// an object is selected when `predicate` is exactly `true` with the object
/// as `@` (its scope hangs off the call's scope: groq-js `createHidden`
/// keeps the call's scope as `^`), then its attributes are walked. Paths
/// come out depth first, an object before its attributes (`unverified:`
/// JavaScript `Object.keys` lists integer-like keys first; the order is
/// unobservable through `changedAny`/`changedOnly`). O(size of `value`)
/// predicate evaluations; recursion depth is the value's nesting depth.
fn anywhere<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    predicate: &crate::ir::Node,
    value: &Value,
    scope: &Scope<'_>,
    path: &mut KeyPath,
    out: &mut Vec<KeyPath>,
) -> Result<(), Error> {
    ev.tick()?;
    match value {
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                path.push(Segment::Index(index));
                anywhere(ev, predicate, item, scope, path, out)?;
                path.pop();
            }
        }
        Value::Object(attributes) => {
            if ev.condition(predicate, &scope.nested(value))? {
                out.push(path.clone());
            }
            for (key, child) in attributes.iter() {
                path.push(Segment::Key(key.clone()));
                anywhere(ev, predicate, child, scope, path, out)?;
                path.pop();
            }
        }
        scalar_values!() => {}
    }
    Ok(())
}

fn base_paths<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    base: &Selector,
    value: &Value,
    scope: &Scope<'_>,
) -> Result<Vec<KeyPath>, Error> {
    let mut out = Vec::new();
    paths(ev, base, value, scope, &mut out)?;
    Ok(out)
}

fn indexed(path: &[Segment], index: usize) -> KeyPath {
    let mut full = Vec::with_capacity(path.len() + 1);
    full.extend_from_slice(path);
    full.push(Segment::Index(index));
    full
}

/// Whether a filter keeps `item`. groq-js (`selector.ts:51-72`) evaluates the
/// filter over `[item]` in a scope nested in the call's scope, so in the
/// predicate `@` is `item`, `^` is `[item]` and `^.^` the call's `@`.
fn matches<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    predicate: &crate::ir::Node,
    item: &Value,
    scope: &Scope<'_>,
) -> Result<bool, Error> {
    let wrapper = Value::array(vec![item.clone()]);
    let outer = scope.nested(&wrapper);
    ev.condition(predicate, &outer.nested(item))
}
