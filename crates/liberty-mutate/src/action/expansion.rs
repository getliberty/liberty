//! What an actions request expands to: the mutations, and which action each
//! came from, so an error the transaction engine reports for a mutation is
//! answered with the index of the action that sent it (WP §5.4).

use crate::action::error::{ActionError, ActionErrorKind};
use crate::{Mutation, TxnError};

/// The mutations of an actions request, in order, with their actions.
#[derive(Debug)]
pub struct Expansion {
    mutations: Vec<Mutation>,
    /// For each action, the number of mutations up to and including it.
    ends: Vec<usize>,
}

impl Expansion {
    /// `mutations`, where action `i` produced those before `ends[i]` and
    /// not before `ends[i - 1]`.
    pub(crate) fn new(mutations: Vec<Mutation>, ends: Vec<usize>) -> Self {
        Self { mutations, ends }
    }

    /// The mutations, in order.
    pub fn mutations(&self) -> &[Mutation] {
        &self.mutations
    }

    /// The index of the action that produced mutation `mutation`; `None`
    /// past the last mutation. O(log actions). With a plan's
    /// [`crate::MutationResult::mutation`], it gives each result's action.
    pub fn action_of(&self, mutation: usize) -> Option<usize> {
        let action = self.ends.partition_point(|&end| end <= mutation);
        (action < self.ends.len()).then_some(action)
    }

    /// `error`, from planning these mutations, as the error of the action
    /// that produced the failing mutation (`items[].index`): a mutation
    /// error as [`ActionErrorKind::Mutation`], a source error with its
    /// action. O(log actions).
    pub fn plan_error<E>(&self, error: TxnError<E>) -> ActionError<E> {
        match error {
            TxnError::Mutation(error) => ActionError::Item {
                index: self.action_index(error.index),
                kind: ActionErrorKind::Mutation(error),
            },
            TxnError::Source { index, error } => ActionError::Source {
                action: Some(self.action_index(index)),
                error,
            },
        }
    }

    /// The action of mutation `mutation`, which planning these mutations
    /// reported. Planning reports indices into `mutations`, so one exists;
    /// an index past the end could only come from planning another list,
    /// and is charged to the last action rather than lost.
    fn action_index(&self, mutation: usize) -> usize {
        debug_assert!(
            mutation < self.mutations.len(),
            "mutation {mutation} of {}: not from planning this expansion",
            self.mutations.len()
        );
        let last = self.ends.len().saturating_sub(1);
        self.action_of(mutation).unwrap_or(last)
    }
}
