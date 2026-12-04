//! Array and object construction, splats included (groq-js `evaluate.ts`
//! `Array` and `Object`, spec `EvaluateObject`). The rules and their
//! charges are written once, in [`build_array`] and [`build_object`], over
//! a [`Literal`] port: plain evaluation ([`array`], [`object`]) and the
//! source map (`source_map::eval::object`), which also records where each
//! value came from.

use crate::Error;
use crate::eval::{Evaluator, Scope, probe_bytes};
use crate::ir::{ArrayItem, Node, NullAttribute, ObjectItem};
use crate::source::DocumentSource;
use crate::value::{Container, Key, Object, Value};

/// How the items of one literal are evaluated and where their values came
/// from is recorded. The plain evaluation records nothing (`Origin = ()`),
/// so its build compiles to the rules alone.
pub(crate) trait Literal<S: DocumentSource + ?Sized> {
    /// What an evaluated item carries besides its value.
    type Origin;

    /// The value of `node` in the literal's scope, and its origin.
    fn eval(
        &mut self,
        ev: &mut Evaluator<'_, S>,
        node: &Node,
    ) -> Result<(Value, Self::Origin), Error>;

    /// Whether `node` is exactly `true` in the literal's scope.
    fn condition(&mut self, ev: &mut Evaluator<'_, S>, node: &Node) -> Result<bool, Error>;

    /// The element just pushed came from `origin`.
    fn element(&mut self, origin: Self::Origin);

    /// Element `index` of a splatted array, `element`, was just pushed.
    fn splat_element(&mut self, from: &Self::Origin, index: usize, element: &Value);

    /// Attribute `key` was just set from `origin`.
    fn attribute(&mut self, key: &Key, origin: Self::Origin);

    /// Attribute `key` of a splatted object was just set.
    fn splat_attribute(&mut self, from: &Self::Origin, key: &Key);
}

/// The plain evaluation of a literal in `scope`.
struct Plain<'a, 'p>(&'a Scope<'p>);

impl<S: DocumentSource + ?Sized> Literal<S> for Plain<'_, '_> {
    type Origin = ();

    fn eval(&mut self, ev: &mut Evaluator<'_, S>, node: &Node) -> Result<(Value, ()), Error> {
        Ok((ev.eval(node, self.0)?, ()))
    }

    fn condition(&mut self, ev: &mut Evaluator<'_, S>, node: &Node) -> Result<bool, Error> {
        ev.condition(node, self.0)
    }

    fn element(&mut self, (): ()) {}

    fn splat_element(&mut self, (): &(), _: usize, _: &Value) {}

    fn attribute(&mut self, _: &Key, (): ()) {}

    fn splat_attribute(&mut self, (): &(), _: &Key) {}
}

/// `[a, ...b]` in `scope`.
pub(crate) fn array<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    items: &[ArrayItem],
    scope: &Scope<'_>,
) -> Result<Value, Error> {
    build_array(ev, items, &mut Plain(scope))
}

/// `{k: v, ...o, cond => {…}}` in `scope`.
pub(crate) fn object<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    items: &[ObjectItem],
    scope: &Scope<'_>,
) -> Result<Value, Error> {
    build_object(ev, items, &mut Plain(scope))
}

/// `[a, ...b]`: splatting a non-array adds nothing. `O(elements)`.
pub(crate) fn build_array<S: DocumentSource + ?Sized, L: Literal<S>>(
    ev: &mut Evaluator<'_, S>,
    items: &[ArrayItem],
    literal: &mut L,
) -> Result<Value, Error> {
    ev.container(Container::Array)?;
    let mut result = Vec::with_capacity(items.len());
    for item in items {
        let (value, origin) = literal.eval(ev, &item.value)?;
        if !item.splat {
            ev.output(1)?;
            result.push(value);
            literal.element(origin);
        } else if let Value::Array(elements) = value {
            // Copied: a step and an output per element.
            ev.visit(elements.len())?;
            ev.output(elements.len())?;
            result.reserve(elements.len());
            for (index, element) in elements.iter().enumerate() {
                result.push(element.clone());
                literal.splat_element(&origin, index, element);
            }
        }
    }
    Ok(Value::array(result))
}

/// `{k: v, ...o, cond => {…}}`: later keys overwrite earlier ones in place;
/// splatting a non-object adds nothing; a conditional splat applies only
/// when its condition is `true`. `O(attributes)`.
pub(crate) fn build_object<S: DocumentSource + ?Sized, L: Literal<S>>(
    ev: &mut Evaluator<'_, S>,
    items: &[ObjectItem],
    literal: &mut L,
) -> Result<Value, Error> {
    ev.container(Container::Object)?;
    let mut result = Object::with_capacity(items.len());
    for item in items {
        match item {
            ObjectItem::Attribute { key, value, nulls } => {
                let (value, origin) = literal.eval(ev, value)?;
                if value.is_null() && *nulls == NullAttribute::Omit {
                    continue;
                }
                ev.attributes(1)?;
                ev.read(probe_bytes(key.as_str().len()))?;
                result.insert(key.clone(), value);
                literal.attribute(key, origin);
            }
            ObjectItem::Splat(value) => {
                let splatted = literal.eval(ev, value)?;
                splat(ev, splatted, &mut result, literal)?;
            }
            ObjectItem::ConditionalSplat { cond, value } => {
                if literal.condition(ev, cond)? {
                    let splatted = literal.eval(ev, value)?;
                    splat(ev, splatted, &mut result, literal)?;
                }
            }
        }
    }
    Ok(Value::object(result))
}

fn splat<S: DocumentSource + ?Sized, L: Literal<S>>(
    ev: &mut Evaluator<'_, S>,
    (value, origin): (Value, L::Origin),
    result: &mut Object,
    literal: &mut L,
) -> Result<(), Error> {
    if let Value::Object(attributes) = value {
        // Copied: a step and an output per attribute.
        ev.visit(attributes.len())?;
        ev.attributes(attributes.len())?;
        for (key, value) in attributes.iter() {
            ev.read(probe_bytes(key.as_str().len()))?;
            result.insert(key.clone(), value.clone());
            literal.splat_attribute(&origin, key);
        }
    }
    Ok(())
}
