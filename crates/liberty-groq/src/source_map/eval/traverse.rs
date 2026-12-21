//! Value-mode provenance propagation for traversals, projections and `->`.

use super::dispatch::{Root, SourceMapState, TrackedScope, eval as eval_node, is_document_stream};
use super::object;
use super::stream::{collect_stream, stream};
use crate::Error;
use crate::eval::{
    Consumer, Evaluator, Flow, node_streams, probe_bytes, resolve_deref, resolve_element_position,
    slice_bounds,
};
use crate::ir::{NestedElement, Node, NodeKind, NonObject, ObjectItem};
use crate::source::DocumentSource;
use crate::source_map::model::{Provenance, Tracked};
use crate::value::{Container, Key, Value};

/// Evaluates a traversal node with provenance in `scope`.
pub(super) fn eval<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    state: &mut SourceMapState,
    node: &Node,
    scope: &TrackedScope<'_>,
) -> Result<Tracked, Error> {
    value(ev, state, node, scope.as_root())
}

/// Evaluates a chain link rooted at `root`.
pub(super) fn value<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    state: &mut SourceMapState,
    node: &Node,
    root: Root<'_>,
) -> Result<Tracked, Error> {
    match &node.kind {
        NodeKind::This => Ok(Tracked::new(root.this.clone(), root.prov.clone())),
        NodeKind::AttributeAccess { base, key } => attr(ev, state, base, key, root),
        NodeKind::ElementAccess {
            base,
            index,
            nested,
        } => element(ev, state, node, base, *index, *nested, root),
        NodeKind::Slice { base, start, end } if *start < 0 || *end < 0 => {
            slice_negative(ev, state, base, *start, *end, root)
        }
        NodeKind::Slice { .. }
        | NodeKind::Filter { .. }
        | NodeKind::Map { .. }
        | NodeKind::FlatMap { .. } => collect_stream(ev, state, node, root),
        NodeKind::ArrayCoerce(base) => match link(ev, state, base, root)? {
            tracked @ Tracked {
                value: Value::Array(_),
                ..
            } => Ok(tracked),
            _ => Ok(Tracked::untracked(Value::Null)),
        },
        NodeKind::Projection {
            base,
            object: items,
            non_object,
        } => projection(ev, state, base, items, *non_object, root),
        NodeKind::Deref { base } => deref(ev, state, base, root),
        _ => eval_node(ev, state, node, root.scope),
    }
}

pub(super) fn link<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    state: &mut SourceMapState,
    node: &Node,
    root: Root<'_>,
) -> Result<Tracked, Error> {
    ev.tick()?;
    value(ev, state, node, root)
}

fn attr<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    state: &mut SourceMapState,
    base: &Node,
    key: &Key,
    root: Root<'_>,
) -> Result<Tracked, Error> {
    ev.read(probe_bytes(key.as_str().len()))?;
    if matches!(base.kind, NodeKind::This) {
        return Ok(lookup_attr(root.this, root.prov, key));
    }
    let base = link(ev, state, base, root)?;
    Ok(lookup_attr(&base.value, &base.prov, key))
}

fn lookup_attr(base: &Value, base_prov: &Provenance, key: &Key) -> Tracked {
    match base {
        Value::Object(obj) => match obj.get(key.as_str()) {
            Some(val) => Tracked::new(val.clone(), base_prov.attr(key)),
            None => Tracked::untracked(Value::Null),
        },
        _ => Tracked::untracked(Value::Null),
    }
}

/// Evaluates `base[index]`, stopping streamed bases at `index` (`O(index)`)
/// instead of materialising the whole collection.
fn element<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    state: &mut SourceMapState,
    node: &Node,
    base: &Node,
    index: i64,
    nested: NestedElement,
    root: Root<'_>,
) -> Result<Tracked, Error> {
    if is_document_stream(base) {
        let val = ev.eval(node, &root.scope.eval)?;
        let prov = Provenance::from_doc(&val);
        return Ok(Tracked::new(val, prov));
    }
    if nested == NestedElement::Index
        && let Ok(target) = usize::try_from(index)
        && node_streams(base)
    {
        let mut pos = 0usize;
        let mut found = Tracked::untracked(Value::Null);
        let mut take = |_: &mut Evaluator<'_, S>, _: &mut SourceMapState, item: Tracked| {
            if pos == target {
                found = item;
                return Ok(Flow::Break(()));
            }
            pos += 1;
            Ok(Flow::Continue(()))
        };
        stream(ev, state, base, root, &mut take, Consumer::MayStop)?;
        return Ok(found);
    }
    let base = link(ev, state, base, root)?;
    let Value::Array(items) = base.value else {
        return Ok(Tracked::untracked(Value::Null));
    };
    let resolved = resolve_element_position(&items, index, nested);
    let Some(idx) = usize::try_from(resolved).ok().filter(|&i| i < items.len()) else {
        return Ok(Tracked::untracked(Value::Null));
    };
    let item = &items[idx];
    Ok(Tracked::new(item.clone(), base.prov.elem(idx, item)))
}

fn slice_negative<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    state: &mut SourceMapState,
    base: &Node,
    start: i64,
    end: i64,
    root: Root<'_>,
) -> Result<Tracked, Error> {
    let base = link(ev, state, base, root)?;
    let Value::Array(items) = base.value else {
        return Ok(Tracked::untracked(Value::Null));
    };
    let (from, to) = slice_bounds(&items, start, end);
    let selected = &items[from..to];
    ev.container(Container::Array)?;
    ev.visit(selected.len())?;
    ev.output(selected.len())?;
    let provs: Vec<Provenance> = (from..to).map(|i| base.prov.elem(i, &items[i])).collect();
    Ok(Tracked::new(
        Value::array(selected),
        Provenance::Array(provs.into()),
    ))
}

fn projection<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    state: &mut SourceMapState,
    base: &Node,
    items: &[ObjectItem],
    non_object: NonObject,
    root: Root<'_>,
) -> Result<Tracked, Error> {
    let base = link(ev, state, base, root)?;
    if !non_object.projects(&base.value) {
        return Ok(Tracked::untracked(Value::Null));
    }
    object::object(
        ev,
        state,
        items,
        &root.scope.nested(&base.value, &base.prov),
    )
}

fn deref<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    state: &mut SourceMapState,
    base: &Node,
    root: Root<'_>,
) -> Result<Tracked, Error> {
    let reference = link(ev, state, base, root)?;
    let resolved = resolve_deref(ev, &reference.value)?;
    let prov = Provenance::from_doc(&resolved);
    Ok(Tracked::new(resolved, prov))
}
