//! [`CommitBytes`]: the stored bytes one commit attempt reads (the named
//! documents, then those its selections pick) and writes, against
//! `WriteLimits::max_commit_bytes` (review S6). Charged as rows arrive, so
//! an attempt over it stops reading and is refused before it plans or
//! writes: the client's 400 (`InvalidWrite::TooLarge`).

use crate::write::InvalidWrite;

/// What one attempt has read and written so far, and its limit. O(1).
#[derive(Debug, Clone, Copy)]
pub(crate) struct CommitBytes {
    used: usize,
    limit: usize,
}

impl CommitBytes {
    /// Nothing charged yet, at most `limit` bytes.
    pub(crate) fn new(limit: usize) -> Self {
        Self { used: 0, limit }
    }

    /// Charges `bytes`; refuses once the total passes the limit.
    pub(crate) fn charge(&mut self, bytes: usize) -> Result<(), InvalidWrite> {
        self.used = self.used.saturating_add(bytes);
        if self.used > self.limit {
            return Err(InvalidWrite::TooLarge { limit: self.limit });
        }
        Ok(())
    }
}
