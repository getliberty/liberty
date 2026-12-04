//! The value of a chain link: access, projection, `->` and the
//! materialised result of a streamed node. See the module docs of
//! `traverse` for how `this` and `scope` split a chain's root.

use super::stream;
use crate::Error;
use crate::eval::nodes::deref;
use crate::eval::nodes::deref::Consumer::Whole;
use crate::eval::nodes::object;
use crate::eval::nodes::operator::Site;
use crate::eval::nodes::operator::operand::lookup;
use crate::eval::nodes::position::{element, slice_negative};
use crate::eval::{Evaluator, Flow, Scope, Sink, probe_bytes};
use crate::ir::{Node, NodeKind, NonObject, ObjectItem, node_kinds};
use crate::source::DocumentSource;
use crate::value::{Container, Key, Value};

/// Evaluates a traversal node to its value.
pub(crate) fn eval<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    node: &Node,
    scope: &Scope<'_>,
) -> Result<Value, Error> {
    value(ev, node, scope.this, scope)
}

/// Streams the elements of an array-valued traversal node; `Ok(false)` when
/// it is not an array.
pub(crate) fn each<'s, S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'s, S>,
    node: &Node,
    scope: &Scope<'_>,
    sink: &mut Sink<'_, 's, S>,
) -> Result<bool, Error> {
    stream(ev, node, scope.this, scope, sink)
}

/// The value of `node`, a chain link whose root `This` is `this`.
pub(super) fn value<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    node: &Node,
    this: &Value,
    scope: &Scope<'_>,
) -> Result<Value, Error> {
    match &node.kind {
        NodeKind::This => Ok(this.clone()),
        NodeKind::AttributeAccess { base, key } => access(ev, node, (base, key), this, scope),
        NodeKind::ElementAccess {
            base,
            index,
            nested,
        } => element(ev, base, *index, *nested, this, scope),
        NodeKind::ArrayCoerce(base) => match link(ev, base, this, scope)? {
            array @ Value::Array(_) => Ok(array),
            _ => Ok(Value::Null),
        },
        NodeKind::Projection {
            base,
            object,
            non_object,
        } => projection(ev, (base, object, *non_object), this, scope),
        NodeKind::Deref { base } => {
            let reference = link(ev, base, this, scope)?;
            deref::resolve(ev, &reference)
        }
        NodeKind::Slice { .. }
        | NodeKind::Filter { .. }
        | NodeKind::Map { .. }
        | NodeKind::FlatMap { .. }
        | NodeKind::Indexed { .. } => collect(ev, node, this, scope),
        node_kinds!(unchained) => ev.eval(node, scope),
    }
}

/// `base{…}`: the projection of `base`'s value, or null when `non_object`
/// says a value of its type is not projected.
fn projection<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    (base, object, non_object): (&Node, &[ObjectItem], NonObject),
    this: &Value,
    scope: &Scope<'_>,
) -> Result<Value, Error> {
    let base = link(ev, base, this, scope)?;
    if !non_object.projects(&base) {
        return Ok(Value::Null);
    }
    object::object(ev, object, &scope.nested(&base))
}

/// `base.key`, the access `node`, charged for hashing the key (SEC-15).
fn access<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    node: &Node,
    (base, key): (&Node, &Key),
    this: &Value,
    scope: &Scope<'_>,
) -> Result<Value, Error> {
    ev.read(probe_bytes(key.as_str().len()))?;
    let site = (Site::of(node), key);
    // `@.name` (every bare identifier): read without cloning `@`.
    if matches!(base.kind, NodeKind::This) {
        return Ok(lookup(ev, this, site).clone());
    }
    let base = link(ev, base, this, scope)?;
    Ok(lookup(ev, &base, site).clone())
}

/// The value of a chain link below the node being evaluated: one step.
pub(crate) fn link<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    node: &Node,
    this: &Value,
    scope: &Scope<'_>,
) -> Result<Value, Error> {
    ev.tick()?;
    value(ev, node, this, scope)
}

/// Materialises a streamed array node; null when it is not an array.
fn collect<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    node: &Node,
    this: &Value,
    scope: &Scope<'_>,
) -> Result<Value, Error> {
    if let NodeKind::Slice { base, start, end } = &node.kind
        && (*start < 0 || *end < 0)
    {
        return slice_negative(ev, base, *start, *end, this, scope);
    }
    ev.container(Container::Array)?;
    let mut items = Vec::new();
    let mut sink = |ev: &mut Evaluator<'_, S>, item| {
        ev.output(1)?;
        items.push(item);
        Ok(Flow::Continue(()))
    };
    let is_array = match &node.kind {
        NodeKind::Map {
            base,
            body,
            deref_paths,
        } => deref::map(ev, (base, body), deref_paths, this, scope, &mut sink, Whole)?,
        _ => stream(ev, node, this, scope, &mut sink)?,
    };
    Ok(if is_array {
        if items.is_empty() {
            static EMPTY: std::sync::LazyLock<std::sync::Arc<[Value]>> =
                std::sync::LazyLock::new(|| std::sync::Arc::from([]));
            Value::Array(std::sync::Arc::clone(&EMPTY))
        } else {
            Value::array(items)
        }
    } else {
        Value::Null
    })
}
