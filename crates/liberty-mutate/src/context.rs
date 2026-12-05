//! State of one patch application: the semantics in force, the work budget
//! and (for [`Semantics::MutatorJs`]) the recursive descenders shared by
//! every matcher of a walk.

use liberty_core::{Limits, PatchLimits};

use crate::error::{Fault, LimitKind};
use crate::matcher::descender::Descender;
use crate::semantics::Semantics;

/// The budgets every application enforces: [`Limits::DEFAULT`]`.patch`
/// (their one home). Applying with configured limits is not offered yet.
pub(crate) const LIMITS: PatchLimits = Limits::DEFAULT.patch;

pub(crate) struct Context {
    pub(crate) semantics: Semantics,
    remaining: u64,
    /// `@sanity/mutator` keeps one list of recursive descenders per walk,
    /// which grows wherever a recursion is found. Unused for
    /// [`Semantics::ContentLake`], where each matcher scopes its own.
    pub(crate) shared_recursives: Vec<Descender>,
}

impl Context {
    pub(crate) fn new(semantics: Semantics) -> Self {
        Self {
            semantics,
            remaining: LIMITS.max_work,
            shared_recursives: Vec::new(),
        }
    }

    /// Spends `units` of the budget, failing once it is gone.
    pub(crate) fn charge(&mut self, units: usize) -> Result<(), Fault> {
        let units = units as u64;
        if let Some(left) = self.remaining.checked_sub(units) {
            self.remaining = left;
            return Ok(());
        }
        self.remaining = 0;
        Err(LimitKind::WorkBudget.into())
    }

    /// Units of the budget spent so far.
    pub(crate) fn spent(&self) -> u64 {
        LIMITS.max_work - self.remaining
    }

    /// See [`Semantics::visits_each_location_once`].
    pub(crate) fn distinct(&self) -> bool {
        self.semantics.visits_each_location_once()
    }

    /// The end beyond which range indices are not expanded, for an array of
    /// `len` elements: `None` under [`Semantics::MutatorJs`]. `grow` allows
    /// one past the end, where `set` and `insert` can still write.
    pub(crate) fn clip(&self, len: Option<usize>, grow: bool) -> Option<usize> {
        if !self.semantics.clips_ranges() {
            return None;
        }
        len.map(|len| len + usize::from(grow))
    }
}
