//! `diff::`/`delta::` selectors: the attribute paths `changedAny` and
//! `changedOnly` compare (groq-js `SELECTOR_BUILDER`, `evaluator/selector.ts`).

use super::node::Node;
use crate::value::Key;

/// A selector argument, built by `lower::selector`.
#[derive(Clone, Debug)]
pub(crate) enum Selector {
    /// `name` or `base.name` (also `base["name"]`).
    Attribute {
        base: Option<Box<Selector>>,
        key: Key,
    },
    /// `base[]`.
    ArrayCoerce(Box<Selector>),
    /// `base[predicate]`.
    Filter {
        base: Box<Selector>,
        predicate: Box<Node>,
    },
    /// `base.(nested)` / `base.(a, b)`.
    Nested {
        base: Box<Selector>,
        nested: Box<Selector>,
    },
    /// `(a, b, …)`.
    Tuple(Box<[Selector]>),
    /// `anywhere(predicate)`: every object at any depth (the value itself
    /// included) where `predicate` is exactly `true`.
    Anywhere(Box<Node>),
}

/// How many scopes a selector predicate is evaluated below the scope of
/// its `diff::`/`delta::` call (`functions/diff/selector.rs`): `anywhere`
/// nests the visited object once; a filter nests a one-element wrapper
/// array, then the item (groq-js `selector.ts`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PredicateDepth {
    /// `anywhere(predicate)`: `@` is the object, `^` the call's scope.
    Anywhere,
    /// `base[predicate]`: `@` is the item, `^` the wrapper, `^.^` the call's scope.
    Filter,
}

impl PredicateDepth {
    /// The number of scope levels below the call's scope.
    pub(crate) fn levels(self) -> u32 {
        match self {
            Self::Anywhere => 1,
            Self::Filter => 2,
        }
    }
}

impl Selector {
    /// Calls `f` on every predicate inside the selector, with how deep below
    /// the call's scope it is evaluated.
    pub(crate) fn try_for_each_predicate_mut<E>(
        &mut self,
        f: &mut dyn FnMut(&mut Node, PredicateDepth) -> Result<(), E>,
    ) -> Result<(), E> {
        match self {
            Self::Attribute { base, .. } => base
                .as_deref_mut()
                .map_or(Ok(()), |base| base.try_for_each_predicate_mut(f)),
            Self::ArrayCoerce(base) => base.try_for_each_predicate_mut(f),
            Self::Filter { base, predicate } => {
                base.try_for_each_predicate_mut(f)?;
                f(predicate, PredicateDepth::Filter)
            }
            Self::Nested { base, nested } => {
                base.try_for_each_predicate_mut(f)?;
                nested.try_for_each_predicate_mut(f)
            }
            Self::Tuple(members) => members
                .iter_mut()
                .try_for_each(|member| member.try_for_each_predicate_mut(f)),
            Self::Anywhere(predicate) => f(predicate, PredicateDepth::Anywhere),
        }
    }
}
