//! Human-readable plans for `explain=true` (task R2): per scan, the SQL
//! that ran, what it covered and whether the source fell back to the
//! unpushed plan.
//!
//! Also the **Contract C1 adapter**: the only code that reads the request
//! flags C1 defines (`residual`, an order key's direction) or builds the
//! evaluator's `Guarantee`. The store works with its own [`Coverage`], so
//! a change of the `liberty_groq` source types (M1b Task 6 turns
//! `Guarantee` and `residual` into enums) is a change to the three
//! functions at the bottom of this file.

use liberty_groq::{Direction, Guarantee, OrderKey, Residual, ScanRequest};

/// One scan of an evaluation, as executed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanExplain {
    /// The statement that produced the rows (after any fallback).
    pub sql: String,
    /// What the SQL applied of the request.
    pub coverage: Coverage,
    /// Why the pushed plan was replaced by the unpushed one, if it was.
    pub fallback: Option<Fallback>,
}

impl ScanExplain {
    /// Maximum number of per-scan explain entries retained or returned for one
    /// query evaluation (SEC-1): bounds explain memory on subquery fan-outs
    /// such as `$items[]{"c": count(*[_type == "a" && title == ^])}`.
    pub const MAX_SCANS: usize = 64;
}

/// Lightweight telemetry summary of one executed scan: what PostgreSQL
/// answered (`coverage`) and whether it fell back (`fallback`), without
/// copying SQL text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScanSummary {
    /// What the SQL applied of the request.
    pub coverage: Coverage,
    /// Why the pushed plan was replaced by the unpushed one, if it was.
    pub fallback: Option<Fallback>,
}

/// Inline-first list of [`ScanSummary`] values collected during an evaluation:
/// stores up to 4 scans inline with zero heap allocation and spills to a `Vec`
/// only when a query executes more than 4 scans.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ScanSummaries {
    inline: [ScanSummary; 4],
    inline_len: u8,
    overflow: Vec<ScanSummary>,
}

impl ScanSummaries {
    /// Appends `summary` (zero heap allocations for the first 4 scans).
    pub fn push(&mut self, summary: ScanSummary) {
        let idx = usize::from(self.inline_len);
        if idx < self.inline.len() {
            self.inline[idx] = summary;
            self.inline_len += 1;
        } else {
            self.overflow.push(summary);
        }
    }

    /// Number of scans recorded.
    pub fn len(&self) -> usize {
        usize::from(self.inline_len) + self.overflow.len()
    }

    /// Whether no scans were recorded.
    pub fn is_empty(&self) -> bool {
        self.inline_len == 0
    }

    /// Iterates every recorded scan in execution order.
    pub fn iter(&self) -> impl Iterator<Item = ScanSummary> + '_ {
        self.inline[..usize::from(self.inline_len)]
            .iter()
            .copied()
            .chain(self.overflow.iter().copied())
    }
}

impl Default for ScanSummary {
    fn default() -> Self {
        Self {
            coverage: Coverage::None,
            fallback: None,
        }
    }
}

/// Which parts of a scan request a statement applies. A slice is only
/// ever applied on top of the filter and the order, so the type cannot
/// claim a slice without them. The variants mirror `liberty_groq`'s
/// `Guarantee` (Contract C1 after M1b Task 6) one to one.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Coverage {
    /// None: the evaluator filters, sorts and slices.
    #[default]
    None,
    /// Only rows matching every constraint (and no residual filter).
    Filtered,
    /// Rows come in the requested order (ties in scan order), but the
    /// evaluator still filters (a residual or unpushed constraint).
    Ordered,
    /// Filtered and ordered; the evaluator slices.
    FilteredOrdered,
    /// Filtered, ordered and only the requested slice.
    Exact,
}

impl Coverage {
    /// The coverage of a statement that applies the filter and/or the
    /// order, without a slice.
    pub fn of(filtered: bool, ordered: bool) -> Self {
        match (filtered, ordered) {
            (false, false) => Self::None,
            (true, false) => Self::Filtered,
            (false, true) => Self::Ordered,
            (true, true) => Self::FilteredOrdered,
        }
    }

    /// Only rows matching every constraint.
    pub fn filtered(self) -> bool {
        matches!(self, Self::Filtered | Self::FilteredOrdered | Self::Exact)
    }

    /// Rows in the requested order.
    pub fn ordered(self) -> bool {
        matches!(self, Self::Ordered | Self::FilteredOrdered | Self::Exact)
    }

    /// Only the requested slice.
    pub fn sliced(self) -> bool {
        self == Self::Exact
    }

    /// Closed telemetry attribute value (`liberty.pushdown.coverage`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Filtered => "filtered",
            Self::Ordered => "ordered",
            Self::FilteredOrdered => "filtered_ordered",
            Self::Exact => "exact",
        }
    }
}

/// How `EXPLAIN` plans a statement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanMode {
    /// For these bind values (what the first executions of a statement
    /// use).
    Custom,
    /// Without bind values (`EXPLAIN (GENERIC_PLAN)`): what a cached
    /// statement uses once PostgreSQL settles on a generic plan.
    Generic,
}

/// Why a scan fell back to the unpushed plan. Each case is also logged at
/// `error` level: it is a planner bug or a database failure to look at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fallback {
    /// The pushed statement failed in the database.
    SqlError,
    /// A sliced page broke a constraint or the order (runtime self-check).
    SelfCheck,
}

impl Fallback {
    /// Closed telemetry attribute value (`liberty.pushdown.fallback`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SqlError => "sql_error",
            Self::SelfCheck => "self_check",
        }
    }
}

/// C1: the evaluator's view of `coverage`.
pub(crate) fn guarantee(coverage: Coverage) -> Guarantee {
    match coverage {
        Coverage::None => Guarantee::None,
        Coverage::Filtered => Guarantee::Filtered,
        Coverage::Ordered => Guarantee::Ordered,
        Coverage::FilteredOrdered => Guarantee::FilteredOrdered,
        Coverage::Exact => Guarantee::Exact,
    }
}

/// C1: whether the filter has parts the constraints do not express.
pub(crate) fn has_residual(request: &ScanRequest) -> bool {
    request.residual == Residual::Some
}

/// C1: whether `key` sorts descending.
pub(crate) fn is_descending(key: &OrderKey) -> bool {
    key.direction == Direction::Desc
}
