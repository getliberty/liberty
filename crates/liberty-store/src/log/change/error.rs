//! How following the log fails: [`LogError::Corrupt`] when the log
//! disagrees with itself (deterministic: reading again gives the same
//! answer, so a consumer stops there and never skips it),
//! [`LogError::Pruned`] when history retention deleted the positions a
//! consumer stood before, or [`LogError::Transient`] when a read failed
//! and may succeed again.

use crate::error::StoreError;
use crate::log::Seq;

/// Why a change could not be read from the log.
#[derive(Debug, thiserror::Error)]
pub enum LogError {
    /// The log cannot be followed past this point.
    #[error(transparent)]
    Corrupt(#[from] Corruption),
    /// History retention pruned the positions after `after` through
    /// `through`: they no longer exist. The log goes on after `through`;
    /// what a consumer misses is its own decision (a listener halts, the
    /// webhook worker records the stretch and goes on).
    #[error("the log after seq {after} was pruned through seq {through}")]
    Pruned {
        /// The last position the consumer read.
        after: u64,
        /// The retention watermark: the last pruned position.
        through: u64,
    },
    /// Reading the store failed; retry.
    #[error(transparent)]
    Transient(StoreError),
}

/// Where and how the log disagrees with itself: a bug or a corrupt log,
/// never repaired by the reader.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Corruption {
    /// The log skipped or repeated a position, on two reads.
    #[error("the log jumped from seq {after} to {found}")]
    LogGap {
        /// The last position read.
        after: u64,
        /// The position read next.
        found: u64,
    },
    /// A stored part of transaction `seq` does not decode or does not
    /// agree with the rest of the log.
    #[error("transaction at seq {seq} cannot be read: {reason}")]
    Undecodable {
        /// Its position.
        seq: u64,
        /// What is wrong with it.
        reason: String,
    },
}

impl Corruption {
    /// [`Corruption::Undecodable`] at `seq`.
    pub fn undecodable(seq: Seq, reason: impl std::fmt::Display) -> Self {
        Self::Undecodable {
            seq: seq.get(),
            reason: reason.to_string(),
        }
    }
}

impl LogError {
    /// How a consumer that may not miss a change (a listener) stops: at
    /// the corruption, a pruned stretch read as the gap it leaves
    /// ([`Corruption::LogGap`]); or, for a failed read, the store error
    /// to retry on.
    pub fn into_halt(self) -> Result<Corruption, StoreError> {
        match self {
            Self::Corrupt(reason) => Ok(reason),
            Self::Pruned { after, through } => Ok(Corruption::LogGap {
                after,
                found: through + 1,
            }),
            Self::Transient(error) => Err(error),
        }
    }

    /// A failed store read while materializing transaction `seq`: a log
    /// that disagrees with itself (deterministic) is corrupt; anything
    /// else is transient.
    pub(crate) fn from_read(seq: Seq, error: StoreError) -> Self {
        match error {
            StoreError::InvalidStoredValue { .. } | StoreError::Effects { .. } => {
                Self::Corrupt(Corruption::undecodable(seq, error))
            }
            error => Self::Transient(error),
        }
    }
}
