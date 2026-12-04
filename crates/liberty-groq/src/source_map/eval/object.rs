//! Array literals, object literals and splats (`...`) with `O(1)` amortized
//! per-attribute provenance (`O(K)` total across `K` attributes/splats):
//! the evaluator's literal rules (`eval::build_array`, `build_object`) over
//! a port that records each value's provenance.

use std::sync::Arc;

use indexmap::IndexMap;

use super::dispatch::{SourceMapState, TrackedScope, eval};
use crate::Error;
use crate::eval::{Evaluator, Literal, build_array, build_object};
use crate::ir::{ArrayItem, Node, ObjectItem};
use crate::source::DocumentSource;
use crate::source_map::model::{Provenance, Tracked};
use crate::value::{Key, Value};

/// A literal evaluated with provenance in `scope`: an array's element
/// provenance, or an object's attribute provenance, in order.
struct Tracking<'a, 'p> {
    state: &'a mut SourceMapState,
    scope: &'a TrackedScope<'p>,
    elements: Vec<Provenance>,
    fields: IndexMap<Key, Provenance>,
}

impl<S: DocumentSource + ?Sized> Literal<S> for Tracking<'_, '_> {
    type Origin = Provenance;

    fn eval(
        &mut self,
        ev: &mut Evaluator<'_, S>,
        node: &Node,
    ) -> Result<(Value, Provenance), Error> {
        let tracked = eval(ev, self.state, node, self.scope)?;
        Ok((tracked.value, tracked.prov))
    }

    fn condition(&mut self, ev: &mut Evaluator<'_, S>, node: &Node) -> Result<bool, Error> {
        ev.condition(node, &self.scope.eval)
    }

    fn element(&mut self, origin: Provenance) {
        self.elements.push(origin);
    }

    fn splat_element(&mut self, from: &Provenance, index: usize, element: &Value) {
        self.elements.push(from.elem(index, element));
    }

    fn attribute(&mut self, key: &Key, origin: Provenance) {
        self.fields.insert(key.clone(), origin);
    }

    fn splat_attribute(&mut self, from: &Provenance, key: &Key) {
        self.fields.insert(key.clone(), from.attr(key));
    }
}

/// `[a, ...b]` with element provenance. `O(N)`.
pub(super) fn array<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    state: &mut SourceMapState,
    items: &[ArrayItem],
    scope: &TrackedScope<'_>,
) -> Result<Tracked, Error> {
    let mut tracking = Tracking {
        state,
        scope,
        elements: Vec::with_capacity(items.len()),
        fields: IndexMap::new(),
    };
    let value = build_array(ev, items, &mut tracking)?;
    Ok(Tracked::new(
        value,
        Provenance::Array(tracking.elements.into()),
    ))
}

/// `{k: v, ...o, cond => {…}}` with `O(1)` amortized per-attribute provenance
/// (`O(K)` total across `K` attributes/splats).
pub(super) fn object<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    state: &mut SourceMapState,
    items: &[ObjectItem],
    scope: &TrackedScope<'_>,
) -> Result<Tracked, Error> {
    let mut tracking = Tracking {
        state,
        scope,
        elements: Vec::new(),
        fields: IndexMap::with_capacity(items.len()),
    };
    let value = build_object(ev, items, &mut tracking)?;
    Ok(Tracked::new(
        value,
        Provenance::Object(Arc::new(tracking.fields)),
    ))
}
