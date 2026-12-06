//! A transaction's position in its dataset's sequenced log (`txn_seq.seq`,
//! stamped by `liberty_write.sequence`, migration 0008): dense, gap-free
//! and increasing per dataset. The listener resumes from one; the history
//! reads list in its order.

/// A position in one dataset's sequenced log. [`Seq::ORIGIN`] is "before
/// the first transaction"; the first sequenced transaction is 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Seq(u64);

impl Seq {
    /// Before the first transaction: reading "after" it reads the whole log.
    pub const ORIGIN: Self = Self(0);

    /// The position as a number.
    pub const fn get(self) -> u64 {
        self.0
    }
}

impl From<u64> for Seq {
    fn from(position: u64) -> Self {
        Self(position)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origin_precedes_every_sequenced_transaction() {
        assert!(Seq::ORIGIN < Seq::from(1));
        assert_eq!(Seq::from(7).get(), 7);
    }
}
