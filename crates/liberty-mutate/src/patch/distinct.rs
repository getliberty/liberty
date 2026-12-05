//! Following several leads under [`crate::Semantics::ContentLake`]: each
//! child the leads reach is processed once, with one matcher that does the
//! work of all the leads that reached it.

use std::borrow::Cow;

use liberty_value::Value;

use crate::context::Context;
use crate::error::Fault;
use crate::jsnum;
use crate::matcher::engine::{LeadTarget, MatchResult, Matcher};
use crate::matcher::expression::to_indices;
use crate::matcher::probe::js_key_positions;
use crate::ops::prepare_edits;
use crate::patch::walk::{Action, descend_into, make_way};
use crate::path::Expr;

/// The children the leads reach, by position in the value, each with the
/// matchers (indices into [`MatchResult::matchers`]) that reach it, in
/// first-reached order.
#[derive(Default)]
struct Reached {
    order: Vec<(usize, Vec<usize>)>,
    /// Position → index in `order`.
    by_position: Vec<Option<usize>>,
}

impl Reached {
    fn add(&mut self, position: usize, matcher: usize) {
        if self.by_position.len() <= position {
            self.by_position.resize(position + 1, None);
        }
        if let Some(at) = self.by_position[position] {
            let matchers = &mut self.order[at].1;
            if !matchers.contains(&matcher) {
                matchers.push(matcher);
            }
            return;
        }
        self.by_position[position] = Some(self.order.len());
        self.order.push((position, vec![matcher]));
    }
}

pub(crate) fn follow_distinct(
    matched: &MatchResult,
    mut result: Value,
    action: Action<'_>,
    ctx: &mut Context,
    depth: usize,
) -> Result<Value, Fault> {
    // Create the attributes `set` walks through first, in lead order.
    for lead in &matched.leads {
        if let LeadTarget::Step(Expr::Attribute(name)) = &lead.target {
            make_way(&mut result, name, action.op);
        }
    }
    let mut reached = Reached::default();
    for lead in &matched.leads {
        for position in positions(&lead.target, &result, ctx)? {
            reached.add(position, lead.matcher);
        }
    }
    if let Value::Array(items) = &mut result {
        prepare_edits(items, reached.order.len(), ctx)?;
    }
    for (position, matchers) in &reached.order {
        let matcher = match matchers.as_slice() {
            [one] => Cow::Borrowed(&matched.matchers[*one]),
            many => Cow::Owned(Matcher::merge(many.iter().map(|m| &matched.matchers[*m]))),
        };
        let slot = match &mut result {
            Value::Array(items) => items.get_mut(*position),
            Value::Object(map) => map.get_index_mut(*position),
            Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => None,
        };
        if let Some(slot) = slot {
            descend_into(slot, &matcher, action, ctx, depth)?;
        }
    }
    Ok(result)
}

/// The positions of the children a lead reaches in `value`.
fn positions(target: &LeadTarget, value: &Value, ctx: &mut Context) -> Result<Vec<usize>, Fault> {
    match (target, value) {
        (LeadTarget::Step(step @ (Expr::Index(_) | Expr::Range(_))), Value::Array(items)) => {
            let len = items.len();
            Ok(to_indices(step, Some(len), ctx, false)?
                .into_iter()
                .filter_map(|i| jsnum::slot(i, len))
                .collect())
        }
        (LeadTarget::Step(Expr::Attribute(name)), Value::Object(map)) => {
            Ok(map.position(name).into_iter().collect())
        }
        (LeadTarget::Children { count }, Value::Array(items)) => {
            Ok((0..(*count).min(items.len())).collect())
        }
        (LeadTarget::Children { count }, Value::Object(map)) => Ok(js_key_positions(map, *count)),
        (
            LeadTarget::Step(Expr::Index(_) | Expr::Range(_) | Expr::Attribute(_))
            | LeadTarget::Children { .. },
            _,
        ) => Ok(Vec::new()),
        (
            LeadTarget::Step(
                step @ (Expr::SelfRef
                | Expr::Union(_)
                | Expr::Path(_)
                | Expr::Recursive(_)
                | Expr::Constraint(_)),
            ),
            _,
        ) => Err(Fault::unsupported(step)),
    }
}
