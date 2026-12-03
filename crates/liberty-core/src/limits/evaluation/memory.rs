//! [`QueryMemory`] and its split into the [`EvaluationMemory`] of one
//! evaluation: the one home of how query memory is shared.

use std::num::NonZeroUsize;

/// Bytes all concurrent query evaluations may use together. The server
/// sizes it from the host ([`MemoryPlan`](crate::limits::MemoryPlan),
/// SEC-4) or reads it from `LIBERTY_DB_QUERY_MEMORY_MIB`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct QueryMemory(u64);

impl QueryMemory {
    /// The budget for a host whose memory is unknown.
    pub const DEFAULT: Self = Self(2 << 30);

    /// `bytes` for all evaluations together.
    pub const fn new(bytes: u64) -> Self {
        Self(bytes)
    }

    /// The bytes.
    pub const fn bytes(self) -> u64 {
        self.0
    }

    /// What one of `slots` concurrent evaluations may hold: an equal share,
    /// at most [`EvaluationMemory::CAP`], split by
    /// [`EvaluationMemory::split`]. So `slots × total ≤ self`. `O(1)`.
    pub const fn per_evaluation(self, slots: NonZeroUsize) -> EvaluationMemory {
        let share = self.0 / slots.get() as u64;
        EvaluationMemory::split(if share < EvaluationMemory::CAP {
            share
        } else {
            EvaluationMemory::CAP
        })
    }
}

/// The bytes one query evaluation may hold, by what holds them. Built only
/// by [`EvaluationMemory::split`]; its [`total`](Self::total) is never more
/// than the share it was split from.
///
/// | Share | Of the evaluation's bytes | Over it |
/// |---|---|---|
/// | `scan` | 1/4 | the query fails (scan limit) |
/// | `output`, built | 1/4 | the query fails (output bytes) |
/// | `output`, serialised | 1/4 | the query fails (output bytes) |
/// | `join` | 1/8 | not kept; the result is the same |
/// | `cache` | 1/8 | not cached; the result is the same |
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EvaluationMemory {
    /// Stored text read and the values parsed from it, counted as rows
    /// arrive: every stored value the evaluation can hold was read.
    pub scan: u64,
    /// Values and text the evaluation builds, held at once; and, as a
    /// second copy, its result serialised as JSON until the response is
    /// sent.
    pub output: u64,
    /// Join domains, indexes and key sets (`liberty-groq` `eval::join`).
    pub join: u64,
    /// The cache of shared subqueries (`liberty-groq` `eval::reuse`).
    pub cache: u64,
}

impl EvaluationMemory {
    /// The most one evaluation may hold, however large the host: its
    /// output share is then 128 MiB, far above any Studio or client
    /// result.
    pub const CAP: u64 = 512 << 20;

    /// One evaluation alone with the default query memory: what libraries
    /// and tests run under (`Limits::DEFAULT.query.memory`).
    pub const DEFAULT: Self = QueryMemory::DEFAULT.per_evaluation(NonZeroUsize::MIN);

    /// `bytes` split into the shares of the table above. `O(1)`.
    pub const fn split(bytes: u64) -> Self {
        Self {
            scan: bytes / 4,
            output: bytes / 4,
            join: bytes / 8,
            cache: bytes / 8,
        }
    }

    /// Every byte the shares allow, the serialised output included.
    pub const fn total(&self) -> u64 {
        self.scan + 2 * self.output + self.join + self.cache
    }
}
