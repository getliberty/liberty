//! Operands read in place: a constant, `@`, `^` or an attribute path from
//! `@` (`_type`, `author._ref`) already exists in the query or the
//! document, so an operator reads it borrowed instead of cloning it (and
//! paying two reference-count updates) once per row. Charged exactly as
//! `Evaluator::eval` charges the same nodes.

use std::borrow::Cow;

use super::Site;
use crate::eval::{Evaluator, Scope, probe_bytes};
use crate::ir::{Node, NodeKind};
use crate::source::DocumentSource;
use crate::value::{Key, Object, Value};
use crate::{Error, Invariant};

static NULL: Value = Value::Null;

/// The value of `node` in `scope`, borrowed when it already exists,
/// otherwise evaluated. `O(path length)` for a borrowed operand.
pub(crate) fn operand<'a, 's: 'a, S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'s, S>,
    node: &'a Node,
    scope: &Scope<'a>,
) -> Result<Cow<'a, Value>, Error> {
    let borrowed = match &node.kind {
        NodeKind::Const(value) => value,
        NodeKind::Param(slot) => ev
            .param(*slot)
            .ok_or_else(|| Error::internal(Invariant::UnboundParameter, node.span))?,
        NodeKind::This => scope.this,
        NodeKind::Parent(n) => scope.ancestor(*n).map_or(&NULL, |scope| scope.this),
        NodeKind::AttributeAccess { .. } if is_path(node) => {
            return attribute(ev, node, scope.this).map(Cow::Borrowed);
        }
        _ => return ev.eval(node, scope).map(Cow::Owned),
    };
    ev.tick()?;
    Ok(Cow::Borrowed(borrowed))
}

/// Whether `node` is an attribute path from `@` (`_type`, `author._ref`).
pub(crate) fn is_path(node: &Node) -> bool {
    match &node.kind {
        NodeKind::This => true,
        NodeKind::AttributeAccess { base, .. } => is_path(base),
        _ => false,
    }
}

/// The value of the attribute path `node` in `document`, charged as the
/// evaluator charges it: a step and the key's lookup bytes per attribute.
/// Null where an attribute is missing or read from a non-object.
pub(crate) fn attribute<'v, S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    node: &Node,
    document: &'v Value,
) -> Result<&'v Value, Error> {
    let NodeKind::AttributeAccess { base, key } = &node.kind else {
        return Ok(document);
    };
    let object = attribute(ev, base, document)?;
    ev.visit(1)?;
    ev.read(probe_bytes(key.as_str().len()))?;
    Ok(lookup(ev, object, (Site::of(node), key)))
}

/// `value.key` (groq-js `AccessAttribute`) for the access node at `site`:
/// null unless `value` is an object that has `key`. Charged by the caller
/// (this path reader, or `traverse::access` for the same node; the two
/// are pinned equal by `operands_read_in_place_cost_what_evaluating_them_costs`).
pub(crate) fn lookup<'v, S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    value: &'v Value,
    (site, key): (Site, &Key),
) -> &'v Value {
    match value {
        Value::Object(attributes) => ev.hints().get(attributes, site, key).unwrap_or(&NULL),
        _ => &NULL,
    }
}

/// Entries of [`AttributeHints`]: `2^HINT_BITS`.
const HINT_BITS: u32 = 6;
const HINTS: usize = 1 << HINT_BITS;

/// The entry of the access at address `site`: the top bits of the address
/// times 2^64/φ (Fibonacci hashing), one multiply. The shift leaves
/// `HINT_BITS` bits, so the cast back to `usize` is exact.
fn entry_of(site: usize) -> usize {
    ((site as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> (u64::BITS - HINT_BITS)) as usize
}

/// Where each attribute access last found its key (an inline cache):
/// documents of one type usually share their key order, so the position
/// an access found its key at is tried first and verified by comparing
/// the key, and only a miss hashes the key. Per evaluation, so the tree
/// stays immutable and shareable; direct-mapped by the access's address
/// (one multiply), so a collision only evicts. `O(|key|)` per hit.
#[derive(Debug)]
pub(crate) struct AttributeHints([Option<(usize, u32)>; HINTS]);

impl Default for AttributeHints {
    fn default() -> Self {
        Self([None; HINTS])
    }
}

impl AttributeHints {
    /// `object[key]`, trying the position the access at `site` last found
    /// it at.
    fn get<'v>(&mut self, object: &'v Object, site: Site, key: &Key) -> Option<&'v Value> {
        let site = site.address();
        let entry = &mut self.0[entry_of(site)];
        if let Some((seen, at)) = *entry
            && seen == site
            && let Some((found, value)) = object.get_index(at as usize)
            && found.as_str() == key.as_str()
        {
            return Some(value);
        }
        let (at, _, value) = object.get_full(key.as_str())?;
        *entry = u32::try_from(at).ok().map(|at| (site, at));
        Some(value)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{AttributeHints, Site, operand};
    use crate::eval::{Budget, EvalContext, Evaluator, Held, Scope};
    use crate::lower::bind;
    use crate::parse;
    use crate::source::MemorySource;
    use crate::value::{DateTime, Key, Object, Value};

    /// The value and steps of `text`'s root in a scope of a document under
    /// a parent, read in place or evaluated.
    fn read(text: &str, borrowed: bool) -> (Value, u64, Held) {
        let query = parse(text).unwrap_or_else(|e| panic!("{text}: {e}"));
        let cx = EvalContext::new(DateTime::EPOCH);
        let mut budget = Budget::new(cx.limits);
        let bound = bind(query.ir(), &cx, &mut budget).unwrap_or_else(|e| panic!("{e}"));
        let source = MemorySource::new(Vec::new());
        let mut ev = Evaluator::with_params(&source, &cx, budget, &bound.params);
        let parent = Value::from(json!({"_id": "p"}));
        let document = Value::from(json!({
            "_type": "post", "author": {"_ref": "a"}, "n": 1, "k".repeat(200): 2,
        }));
        let root = Scope::root(&parent);
        let scope = root.nested(&document);
        let mark = ev.mark();
        let value = if borrowed {
            operand(&mut ev, &bound.ir.root, &scope).map(std::borrow::Cow::into_owned)
        } else {
            ev.eval(&bound.ir.root, &scope)
        };
        let held = ev.held_since(mark);
        (
            value.unwrap_or_else(|e| panic!("{text}: {e}")),
            ev.steps(),
            held,
        )
    }

    /// A remembered position is only a guess: a hit is verified by its
    /// key, so documents with other key orders, missing keys or another
    /// site's entry (64 sites share 64 entries here at most by chance)
    /// still read the right attribute.
    #[test]
    fn hints_read_what_the_object_holds_whatever_the_key_order() {
        let objects: Vec<Object> = [
            json!({"a": 1, "b": 2, "c": 3}),
            json!({"b": 4, "a": 5}),
            json!({"c": 6}),
            json!({"a": 7, "b": 8, "c": 9}),
        ]
        .into_iter()
        .map(|json| match Value::from(json) {
            Value::Object(object) => (*object).clone(),
            other => panic!("{other:?}"),
        })
        .collect();
        let sites: Vec<(Site, Key)> = (0..200)
            .map(|i| (Site(4096 + 48 * i), Key::from(["a", "b", "c", "d"][i % 4])))
            .collect();
        let mut hints = AttributeHints::default();
        for _ in 0..3 {
            for object in &objects {
                for (site, key) in &sites {
                    assert_eq!(
                        hints.get(object, *site, key),
                        object.get(key.as_str()),
                        "{key}"
                    );
                }
            }
        }
    }

    #[test]
    fn operands_read_in_place_cost_what_evaluating_them_costs() {
        let long = format!("@.{}", "k".repeat(200));
        for text in [
            "_type",
            "author._ref",
            "author._ref.x",
            "n.x",
            "missing",
            "@",
            "^",
            "^._id",
            "'post'",
            "[1, 2]",
            "n + 1",
            &long,
        ] {
            let (value, steps, held) = read(text, true);
            let (evaluated, evaluated_steps, evaluated_held) = read(text, false);
            assert_eq!((value, steps), (evaluated, evaluated_steps), "{text}");
            assert_eq!(held, evaluated_held, "{text}: held outputs and bytes");
        }
    }

    #[test]
    fn param_operand_borrows_from_bound_params_without_cloning() {
        let query = parse("$p").unwrap();
        let mut cx = EvalContext::new(DateTime::EPOCH);
        cx.params.insert("p".into(), json!("borrowed-value"));
        let mut budget = Budget::new(cx.limits);
        let bound = bind(query.ir(), &cx, &mut budget).unwrap();
        let source = MemorySource::new(Vec::new());
        let mut ev = Evaluator::with_params(&source, &cx, budget, &bound.params);
        let scope = Scope::root(&Value::Null);
        let got = operand(&mut ev, &bound.ir.root, &scope).unwrap();
        assert!(
            matches!(got, std::borrow::Cow::Borrowed(Value::String(s)) if s.as_ref() == "borrowed-value"),
            "direct param operand must borrow from BoundParams, got {got:?}"
        );
    }
}
