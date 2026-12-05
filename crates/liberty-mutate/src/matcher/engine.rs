//! Matches a path against a value one level at a time, producing leads
//! (children to descend into) and targets (values in this one to change).
//!
//! Port of `Matcher` from `@sanity/mutator` (MIT, see
//! `THIRD-PARTY-NOTICES`).
//!
//! Recursive descenders (`..`) differ by [`crate::Semantics`]: `@sanity/mutator`
//! keeps one list per walk that grows wherever a recursion is found, so a
//! recursion found in one branch also matches in later sibling branches and
//! a value can match more than once. Under [`crate::Semantics::ContentLake`] each
//! matcher carries the recursions in scope for its own subtree.

use liberty_value::Value;

use crate::context::Context;
use crate::error::Fault;
use crate::matcher::descender::Descender;
use crate::matcher::expression::{
    field_reference_count, is_attribute_reference, is_index_reference,
};
use crate::matcher::probe::{Container, container};
use crate::matcher::targets::dedup_targets;
use crate::path::Expr;

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Matcher {
    active: Vec<Descender>,
    /// The recursions in scope ([`crate::Semantics::ContentLake`] only).
    recursives: Vec<Descender>,
}

/// What a lead descends into.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum LeadTarget {
    /// The children an index, range or attribute selects.
    Step(Expr),
    /// Every child the value had when it was matched (`count` of them):
    /// how recursions reach deeper values.
    Children { count: usize },
}

/// A target to descend into with the matcher at `matcher` in
/// [`MatchResult::matchers`], followed `copies` times.
pub(crate) struct Lead {
    pub(crate) target: LeadTarget,
    pub(crate) matcher: usize,
    pub(crate) copies: usize,
}

/// The outcome of matching one value.
#[derive(Default)]
pub(crate) struct MatchResult {
    pub(crate) leads: Vec<Lead>,
    pub(crate) matchers: Vec<Matcher>,
    /// Targets in the matched value; empty when nothing is delivered.
    pub(crate) targets: Vec<Expr>,
}

impl Matcher {
    fn new(
        active: Vec<Descender>,
        inherited: &[Descender],
        ctx: &mut Context,
    ) -> Result<Self, Fault> {
        let scoped = ctx.semantics.scopes_recursive_descent();
        let mut recursives = if scoped {
            inherited.to_vec()
        } else {
            Vec::new()
        };
        let mut kept = Vec::with_capacity(active.len());
        for descender in active {
            if !descender.is_recursive() {
                kept.push(descender);
                continue;
            }
            let extracted = descender.extract_recursives()?;
            if !scoped {
                ctx.shared_recursives.extend(extracted);
                continue;
            }
            for found in extracted {
                if !recursives.contains(&found) {
                    recursives.push(found);
                }
            }
        }
        Ok(Self {
            active: kept,
            recursives,
        })
    }

    /// A root matcher with no recursion: it does not depend on the walk, so
    /// it is built once ([`crate::matcher::start::Start`]).
    pub(crate) fn fixed(active: Vec<Descender>) -> Self {
        Self {
            active,
            recursives: Vec::new(),
        }
    }

    /// The matcher for the root of a document.
    pub(crate) fn start(root: &[Descender], ctx: &mut Context) -> Result<Self, Fault> {
        Self::new(root.to_vec(), &[], ctx)
    }

    /// One matcher doing the work of several (the same child reached by
    /// several leads, [`crate::Semantics::ContentLake`] only).
    pub(crate) fn merge<'m>(matchers: impl IntoIterator<Item = &'m Self>) -> Self {
        let mut merged = Self::default();
        for matcher in matchers {
            for descender in &matcher.active {
                if !merged.active.contains(descender) {
                    merged.active.push(descender.clone());
                }
            }
            for descender in &matcher.recursives {
                if !merged.recursives.contains(descender) {
                    merged.recursives.push(descender.clone());
                }
            }
        }
        merged
    }

    fn has_recursives(&self, ctx: &Context) -> bool {
        !self.recursives_in_scope(ctx).is_empty()
    }

    /// The matcher's own recursive descenders, or the walk's shared list.
    fn recursives_in_scope<'a>(&'a self, ctx: &'a Context) -> &'a [Descender] {
        if ctx.semantics.scopes_recursive_descent() {
            &self.recursives
        } else {
            &ctx.shared_recursives
        }
    }

    /// Recursive descenders that apply to `probe`.
    fn active_recursives(&self, probe: &Value, ctx: &Context) -> Vec<Descender> {
        let in_scope = self.recursives_in_scope(ctx);
        let kind = container(probe);
        in_scope
            .iter()
            .filter(|descender| match &descender.head {
                Some(Expr::Constraint(_)) => true,
                Some(head) if kind == Container::Array && is_index_reference(head) => true,
                Some(Expr::Attribute(name)) if kind == Container::Object => {
                    matches!(probe, Value::Object(map) if map.get(name).is_some())
                }
                Some(_) | None => false,
            })
            .cloned()
            .collect()
    }

    pub(crate) fn match_value(
        &self,
        probe: &Value,
        ctx: &mut Context,
    ) -> Result<MatchResult, Fault> {
        if self.is_settled(ctx) {
            // Iterating would rebuild this matcher unchanged: charge what it
            // charges and skip the copy.
            ctx.charge(self.active.len())?;
            return self.extract_matches(probe, ctx);
        }
        self.iterate(probe, ctx)?.extract_matches(probe, ctx)
    }

    /// Whether [`Matcher::iterate`] would return this matcher as it is: no
    /// recursion in scope and no filter left to resolve. (`active` never
    /// holds a recursive head: [`Matcher::new`] extracts those.)
    fn is_settled(&self, ctx: &Context) -> bool {
        !self.has_recursives(ctx) && !self.active.iter().any(Descender::head_is_constraint)
    }

    fn iterate(&self, probe: &Value, ctx: &mut Context) -> Result<Self, Fault> {
        let recursives = self.active_recursives(probe, ctx);
        let mut next = Vec::with_capacity(self.active.len() + recursives.len());
        for descender in self.active.iter().chain(&recursives) {
            ctx.charge(1)?;
            descender.iterate_into(probe, ctx, &mut next)?;
        }
        Self::new(next, &self.recursives, ctx)
    }

    fn extract_matches(&self, probe: &Value, ctx: &mut Context) -> Result<MatchResult, Fault> {
        let kind = container(probe);
        let len = probe.as_array().map(liberty_value::Array::len);
        let distinct = ctx.distinct();
        let mut result = MatchResult::default();
        for descender in &self.active {
            if descender.has_arrived() {
                result.targets.push(Expr::SelfRef);
                continue;
            }
            let Some(head) = &descender.head else {
                continue;
            };
            let skip = match kind {
                Container::Array => !is_index_reference(head),
                Container::Object => !is_attribute_reference(head),
                Container::Primitive => is_index_reference(head),
            };
            if skip {
                continue;
            }
            if descender.tail.is_none() {
                result.targets.push(head.clone());
                continue;
            }
            // Built before counting: building registers recursions.
            let matcher = Self::new(descender.descend()?, &self.recursives, ctx)?;
            let copies = if distinct {
                1
            } else {
                field_reference_count(head, len, ctx)?
            };
            if copies > 0 {
                result.leads.push(Lead {
                    target: LeadTarget::Step(head.clone()),
                    matcher: result.matchers.len(),
                    copies,
                });
                result.matchers.push(matcher);
            }
        }
        if self.has_recursives(ctx) {
            self.push_children_lead(probe, ctx, &mut result)?;
        }
        if distinct {
            dedup_targets(&mut result.targets, ctx)?;
        }
        Ok(result)
    }

    /// The lead of the recursive descenders into every child of `probe`
    /// (none for a primitive or an empty container).
    fn push_children_lead(
        &self,
        probe: &Value,
        ctx: &mut Context,
        result: &mut MatchResult,
    ) -> Result<(), Fault> {
        let matcher = Self::new(Vec::new(), &self.recursives, ctx)?;
        let count = match probe {
            Value::Array(items) => items.len(),
            Value::Object(map) => map.len(),
            Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => 0,
        };
        if count > 0 {
            result.leads.push(Lead {
                target: LeadTarget::Children { count },
                matcher: result.matchers.len(),
                copies: 1,
            });
            result.matchers.push(matcher);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::matcher::start::Start;
    use crate::path::{Path, to_path};
    use crate::semantics::Semantics;

    /// `Matcher.test.ts`: object descent, one level at a time.
    #[test]
    fn basic_path_match() {
        let mut ctx = Context::new(Semantics::MutatorJs);
        let path = Path::parse("a.b").unwrap_or_else(|e| panic!("{e}"));
        let matcher = Start::of(&path)
            .and_then(|start| start.begin(&mut ctx).map(std::borrow::Cow::into_owned))
            .unwrap_or_else(|e| panic!("{e:?}"));
        let doc: Value = r#"{"a": {"b": 1}}"#.parse().unwrap();
        let first = matcher
            .match_value(&doc, &mut ctx)
            .unwrap_or_else(|e| panic!("{e:?}"));
        assert_eq!(first.leads.len(), 1);
        let LeadTarget::Step(step) = &first.leads[0].target else {
            panic!("expected a step");
        };
        assert_eq!(to_path(step), "a");
        assert_eq!(first.targets.len(), 0);
        let second = first.matchers[first.leads[0].matcher]
            .match_value(&r#"{"b": 1}"#.parse().unwrap(), &mut ctx)
            .unwrap_or_else(|e| panic!("{e:?}"));
        assert_eq!(second.leads.len(), 0);
        assert_eq!(second.targets.len(), 1);
        assert_eq!(to_path(&second.targets[0]), "b");
    }

    #[test]
    fn compiled_matchers_cross_threads() {
        fn send_sync<T: Send + Sync>() {}
        send_sync::<Matcher>();
    }
}
