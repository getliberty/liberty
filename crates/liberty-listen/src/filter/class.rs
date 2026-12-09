//! [`FilterClass`]: how the subscription index finds the listeners a
//! change may concern, read from a filter's pushdown constraints.

use std::sync::Arc;

use liberty_groq::{Constraint, Residual};

/// How the subscription index finds the listeners a change may concern.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum FilterClass {
    /// Every document (`*`): no test, no body.
    Everything,
    /// Only these ids (`_id in [...]`); `exact` when that is the whole
    /// filter, so a document found by id needs no test and no body.
    Ids { ids: Vec<Arc<str>>, exact: bool },
    /// Only these types (`_type in [...]`, `_type == …`).
    Types(Vec<Arc<str>>),
    /// Any document: tested on each change.
    Unindexed,
}

/// The index class of a filter whose top-level conjuncts are
/// `constraints` (and more, with a residual). Any one conjunct is a sound
/// index key; the most selective wins: ids, then types.
pub(super) fn classify(constraints: &[Constraint], residual: Residual) -> FilterClass {
    let whole = constraints.len() == 1 && residual == Residual::None;
    if constraints.is_empty() && residual == Residual::None {
        return FilterClass::Everything;
    }
    if let Some(ids) = constraints.iter().find_map(|constraint| match constraint {
        Constraint::IdIn(ids) => Some(ids.clone()),
        _ => None,
    }) {
        return FilterClass::Ids { ids, exact: whole };
    }
    constraints
        .iter()
        .find_map(|constraint| match constraint {
            Constraint::TypeIn(types) => Some(FilterClass::Types(types.clone())),
            _ => None,
        })
        .unwrap_or(FilterClass::Unindexed)
}
