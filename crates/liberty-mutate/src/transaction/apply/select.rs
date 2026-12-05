//! The documents a mutation's target names, read into the view: one by id
//! (no allocation), or a query's selection through the source, each
//! document at most once per mutation.

use std::borrow::Cow;

use liberty_core::DocumentId;

use super::planner::Planner;
use crate::patch::Target;
use crate::transaction::error::TxnError;
use crate::transaction::source::{TxnSource, TxnView};
use crate::transaction::view::Position;

/// The documents one mutation selects, as view positions.
pub(super) enum Selected {
    One(Option<Position>),
    Many(std::vec::IntoIter<Position>),
}

impl Iterator for Selected {
    type Item = Position;

    fn next(&mut self) -> Option<Position> {
        match self {
            Self::One(position) => position.take(),
            Self::Many(positions) => positions.next(),
        }
    }
}

impl<'m, S: TxnSource> Planner<'_, '_, 'm, S> {
    /// The documents `target` of mutation `index` selects. A query's
    /// selection is capped at [`crate::TxnContext::max_selected`], and an
    /// id it returns twice counts once (O(1) per id: each slot remembers
    /// the last mutation that selected it). O(selected) plus the source.
    pub(super) fn select(
        &mut self,
        index: usize,
        target: &'m Target,
    ) -> Result<Selected, TxnError<S::Error>> {
        let (query, params) = match target {
            Target::Id(id) => {
                return Ok(Selected::One(Some(self.touch(index, Cow::Borrowed(id))?)));
            }
            Target::Query { query, params } => (query, params),
        };
        let limit = self.ctx.max_selected;
        let view = TxnView::new(&self.view);
        let mut ids = self
            .source
            .select(query, params, &view, limit)
            .map_err(|error| TxnError::Source { index, error })?;
        ids.truncate(limit);
        let mut positions = Vec::with_capacity(ids.len());
        for id in ids {
            let position = self.touch(index, Cow::Owned(id))?;
            let slot = self.view.slot_mut(position);
            if slot.selected_by != Some(index) {
                slot.selected_by = Some(index);
                positions.push(position);
            }
        }
        Ok(Selected::Many(positions.into_iter()))
    }

    /// The position of `id`, read through the source for mutation `index`
    /// the first time.
    pub(super) fn touch(
        &mut self,
        index: usize,
        id: Cow<'m, DocumentId>,
    ) -> Result<Position, TxnError<S::Error>> {
        self.view
            .touch(id, self.source)
            .map_err(|error| TxnError::Source { index, error })
    }
}
