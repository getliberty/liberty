//! What the diff answers: [`SchemaChanges`], each [`Change`] named by its
//! graphql-js `BreakingChangeType` or `DangerousChangeType` (defined once
//! in `liberty-core` so `liberty-wire` and `liberty-manage` share them).

pub use liberty_core::{BreakingChangeType, DangerousChangeType};

/// One change: its kind and the sentence graphql-js words it with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change<Kind> {
    /// What changed.
    pub kind: Kind,
    /// graphql-js's description, word for word.
    pub description: String,
}

/// Every change from one schema to the next, each list in graphql-js's
/// order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SchemaChanges {
    /// `findBreakingChanges`.
    pub breaking: Vec<Change<BreakingChangeType>>,
    /// `findDangerousChanges`.
    pub dangerous: Vec<Change<DangerousChangeType>>,
}

impl SchemaChanges {
    /// No change at all.
    pub fn is_empty(&self) -> bool {
        self.breaking.is_empty() && self.dangerous.is_empty()
    }

    pub(super) fn breaking(&mut self, kind: BreakingChangeType, description: String) {
        self.breaking.push(Change { kind, description });
    }

    pub(super) fn dangerous(&mut self, kind: DangerousChangeType, description: String) {
        self.dangerous.push(Change { kind, description });
    }
}
