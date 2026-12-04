//! `references(…)` (groq-js `global.ts:126-148`): a depth-first search
//! for `_ref` in `@`.

use std::sync::Arc;

use crate::Error;
use crate::eval::{Evaluator, Site, member, operand};
use crate::functions::Call;
use crate::semantics::Equality;
use crate::source::DocumentSource;
use crate::value::{Value, scalar_values};

/// Whether `@` holds a reference (`_ref`) to one of the ids named by the
/// arguments: strings, or arrays whose string elements count (groq-js
/// `global.ts:126-148`). No ids at all is `false`.
///
/// A single stable array reuses the `in` cache. For ordinary short ids
/// this costs expected `O(ids + nodes + refs)` across all documents once
/// the set fits. Tiny, per-row and variadic inputs keep the scan below.
pub(super) fn references<S: DocumentSource + ?Sized>(
    call: &Call<'_, '_>,
    ev: &mut Evaluator<'_, S>,
) -> Result<Value, Error> {
    let this = call.scope.this;
    if let [node] = call.args {
        // Even in legacy GROQ only strings name ids. A path never equals a
        // string here, which is exactly the modern equality for string keys.
        let site = member::hashable(node);
        if let Some(site) = site
            && let Some(probe) = member::probe_shared(ev, Equality::Groq, node, site)
        {
            return indexed(ev, this, &probe).map(Value::Bool);
        }
        let ids = operand(ev, node, call.scope)?;
        return search(ev, this, std::slice::from_ref(&ids), None, site).map(Value::Bool);
    }
    let mut ids = Vec::with_capacity(call.args.len());
    for node in call.args {
        ids.push(ev.eval(node, call.scope)?);
    }
    has_reference(ev, this, &ids, None).map(Value::Bool)
}

/// Probe each truthy string reference until the first hit.
fn indexed<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    value: &Value,
    probe: &member::Probe,
) -> Result<bool, Error> {
    record_search(ev, value, None, !probe.has_reference_ids(), |ev, id| {
        probe.matches_reference(ev, id)
    })
}

/// What the join index (`eval::join`) records of a document while its
/// `references(…)` term is evaluated: every id the document references.
/// The values the walk visits for the recorder alone are charged a step
/// each, and the recorder pays for them from what it may spend.
pub(crate) trait Recorder<S: DocumentSource + ?Sized> {
    /// Records `id`; `false` once the recorder takes no more.
    fn record(&mut self, ev: &mut Evaluator<'_, S>, id: &Arc<str>) -> Result<bool, Error>;

    /// How many more values the walk may visit for the recorder.
    fn extra(&self) -> usize;

    /// The walk visited `nodes` more values for the recorder.
    fn pay(&mut self, nodes: usize);

    /// The walk is over; it handed the recorder every id when `complete`.
    fn finish(&mut self, complete: bool);
}

/// `references(ids)` for `value` ([`references`]), charged as it charges
/// it. With a `recorder`, the walk goes on past the first match, as far
/// as [`Recorder::extra`] allows, handing it every id.
pub(crate) fn has_reference<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    value: &Value,
    ids: &[Value],
    recorder: Option<&mut dyn Recorder<S>>,
) -> Result<bool, Error> {
    search(ev, value, ids, recorder, None)
}

/// Read every id element once for statistics, then once per `_ref`
/// compared (SEC-15). A paid scan can fund a set within the first row
/// if the document itself contains many references.
fn search<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    value: &Value,
    ids: &[Value],
    recorder: Option<&mut dyn Recorder<S>>,
    site: Option<Site>,
) -> Result<bool, Error> {
    let elements = id_elements(ids);
    let prepare = |ev: &mut Evaluator<'_, S>| {
        if let (Some(site), [Value::Array(items)]) = (site, ids) {
            return member::prepare(ev, Equality::Groq, items, Some(site));
        }
        ev.visit(elements)?;
        Ok(None)
    };
    if let Some(probe) = prepare(ev)? {
        return indexed(ev, value, &probe);
    }
    let (count, longest) = id_stats(ids);
    record_search(ev, value, recorder, count == 0, |ev, id| {
        if let Some(probe) = prepare(ev)? {
            return probe.matches_reference(ev, id);
        }
        ev.read(count.saturating_mul(id.len().min(longest)))?;
        Ok(ids.iter().any(|ids| match ids {
            Value::String(candidate) => &**candidate == id,
            Value::Array(items) => items.iter().any(|item| item.as_str() == Some(id)),
            _ => false,
        }))
    })
}

/// Walk until a decision, then continue only while the recorder has credit.
fn record_search<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    value: &Value,
    recorder: Option<&mut dyn Recorder<S>>,
    empty: bool,
    mut contains: impl FnMut(&mut Evaluator<'_, S>, &str) -> Result<bool, Error>,
) -> Result<bool, Error> {
    let mut walk = Walk::new();
    let Some(recorder) = recorder else {
        if empty {
            return Ok(false);
        }
        let found = walk.search(value, &mut |_, id| contains(ev, id))?;
        ev.visit(walk.walked())?;
        return Ok(found);
    };
    let mut found = false;
    // The values `references()` itself walks: all, unless it decides
    // first (`None` until then). With no ids it walks none.
    let mut decided = empty.then_some(0);
    // The values walked for the recorder that it has paid for.
    let mut paid = 0;
    if decided.is_some() {
        walk.limit(recorder.extra());
    }
    let mut recording = true;
    walk.search(value, &mut |walk, reference| {
        if decided.is_none() && contains(ev, reference)? {
            found = true;
            decided = Some(walk.walked());
            paid = walk.walked();
        }
        if recording {
            if let Some(own) = decided {
                recorder.pay(walk.walked() - paid.max(own));
                paid = walk.walked();
            }
            recording = recorder.record(ev, reference)?;
            if decided.is_some() {
                walk.limit(recorder.extra());
            }
        }
        // Past the decision, the walk goes on only for a recorder.
        Ok(decided.is_some() && !recording)
    })?;
    let walked = walk.walked();
    let own = decided.unwrap_or(walked);
    ev.visit(own)?;
    ev.visit(walked - own)?;
    recorder.pay(walked - paid.max(own));
    recorder.finish(recording && !walk.stopped());
    Ok(found)
}

/// The elements of the id arguments: an array's elements, or the argument
/// itself. `O(arguments)`.
fn id_elements(ids: &[Value]) -> usize {
    ids.iter()
        .map(|ids| ids.as_array().map_or(1, <[Value]>::len))
        .fold(0, usize::saturating_add)
}

/// The number of string ids and the length of the longest. `O(ids)`.
fn id_stats(ids: &[Value]) -> (usize, usize) {
    let mut stats = (0_usize, 0_usize);
    let mut add = |id: &str| {
        stats.0 += 1;
        stats.1 = stats.1.max(id.len());
    };
    for ids in ids {
        match ids {
            Value::String(id) => add(id),
            Value::Array(items) => items.iter().filter_map(Value::as_str).for_each(&mut add),
            _ => {}
        }
    }
    stats
}

/// What a [`Walk`] calls with each id a `_ref` names: `true` stops it.
type Found<'f, 'v> = dyn FnMut(&mut Walk, &'v Arc<str>) -> Result<bool, Error> + 'f;

/// A depth-first search for `_ref`, counting the values it walks, up to a
/// limit. The one definition of which ids a value references.
struct Walk {
    /// Values entered, the one the limit stopped at included.
    entered: usize,
    limit: usize,
}

impl Walk {
    const fn new() -> Self {
        Self {
            entered: 0,
            limit: usize::MAX,
        }
    }

    /// The values walked.
    fn walked(&self) -> usize {
        self.entered.min(self.limit)
    }

    /// Lets the walk visit at most `more` further values.
    fn limit(&mut self, more: usize) {
        self.limit = self.walked().saturating_add(more);
    }

    /// Whether the limit stopped the walk.
    fn stopped(&self) -> bool {
        self.entered > self.limit
    }

    /// Searches `value`: `found` is called with each id a `_ref` names
    /// until it returns `true`, which stops the search (so does the
    /// limit). Like groq-js `hasReference`, an object with a truthy `_ref`
    /// decides by that `_ref` alone: its other attributes are not
    /// searched. `O(nodes)`.
    fn search<'v>(&mut self, value: &'v Value, found: &mut Found<'_, 'v>) -> Result<bool, Error> {
        self.entered += 1;
        if self.stopped() {
            return Ok(true);
        }
        match value {
            Value::Array(items) => {
                for item in items.iter() {
                    if self.search(item, found)? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            Value::Object(attributes) => match attributes.get("_ref") {
                // The object's own `_ref` decides: a string names an id,
                // any other truthy value names none.
                Some(reference) if truthy(reference) => match reference {
                    Value::String(reference) => found(self, reference),
                    _ => Ok(false),
                },
                _ => {
                    for item in attributes.values() {
                        if self.search(item, found)? {
                            return Ok(true);
                        }
                    }
                    Ok(false)
                }
            },
            scalar_values!() => Ok(false),
        }
    }
}

/// JavaScript truthiness of a JSON value (`if (value._ref)`).
fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => *n != 0.0,
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) | Value::DateTime(_) | Value::Path(_) => true,
    }
}
