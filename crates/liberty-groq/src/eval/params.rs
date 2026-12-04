//! Bound parameter values and precompiled `match` patterns for direct,
//! zero-clone evaluation of a shared [`Ir`](crate::ir::Ir) (`groq/bind-clones-ir`).

use crate::ir::{Node, NodeKind};
use crate::semantics::{MatchPattern, MatchRules};
use crate::value::Value;

/// Number of [`MatchRules`] dialects stored per parameter slot.
pub(crate) const MATCH_DIALECTS: usize = 3;

/// Slot offset within a parameter's [`MATCH_DIALECTS`] entries.
pub(crate) const fn match_dialect_index(rules: MatchRules) -> usize {
    match rules {
        MatchRules::Modern => 0,
        MatchRules::Legacy => 1,
        MatchRules::TextQuery => 2,
    }
}

/// Per-evaluation parameter values indexed by `NodeKind::Param(slot)`, plus
/// one precompiled [`MatchPattern`] per `(slot, MatchRules)` used directly as
/// a `match` pattern.
#[derive(Debug, Default)]
pub(crate) struct BoundParams {
    values: Vec<Value>,
    /// Indexed by `slot * MATCH_DIALECTS + match_dialect_index(rules)`.
    matches: Vec<Option<MatchPattern>>,
}

static EMPTY_PARAMS: BoundParams = BoundParams {
    values: Vec::new(),
    matches: Vec::new(),
};

impl BoundParams {
    /// A static empty parameter table, for evaluations with no direct parameters.
    pub(crate) fn empty() -> &'static Self {
        &EMPTY_PARAMS
    }

    pub(crate) fn new(values: Vec<Value>, matches: Vec<Option<MatchPattern>>) -> Self {
        Self { values, matches }
    }

    /// Value bound to parameter `slot`, if present.
    pub(crate) fn get(&self, slot: usize) -> Option<&Value> {
        self.values.get(slot)
    }

    /// Constant value of `node`: either an inline `Const` or a directly bound
    /// `Param`. `O(1)`.
    pub(crate) fn node_const<'a>(&'a self, node: &'a Node) -> Option<&'a Value> {
        match &node.kind {
            NodeKind::Const(value) => Some(value),
            NodeKind::Param(slot) => self.get(*slot),
            _ => None,
        }
    }

    /// Precompiled `MatchPattern` when `pattern` is a directly bound `Param`
    /// that compiled under `rules`. `O(1)`.
    pub(crate) fn node_match(&self, pattern: &Node, rules: MatchRules) -> Option<&MatchPattern> {
        let NodeKind::Param(slot) = pattern.kind else {
            return None;
        };
        let index = slot * MATCH_DIALECTS + match_dialect_index(rules);
        self.matches.get(index).and_then(Option::as_ref)
    }
}
