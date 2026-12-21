//! Following the sequenced log ([`Store::follow_log`]): the one page
//! reader of the listener's tailer, a resumed listener's backfill and the
//! webhook worker's cursor. A page is gap-free: every position after the
//! one the consumer stands on, in order. A page that skips or repeats a
//! position is read once more (a sequencer's commit may become visible
//! just after a later one); on the second read it is
//! [`Corruption::LogGap`], and the consumer stops there: it never moves
//! past a position it did not read. A page that starts right after the
//! retention watermark, when the consumer stood before it, is
//! [`LogError::Pruned`] instead: those positions were deleted, not lost.

use super::error::{Corruption, LogError};
use crate::catalog::DatasetHandle;
use crate::history::retention_watermark;
use crate::log::{LogEntry, LogRead, Seq, log_page};
use crate::store::Store;

/// The stored (compressed) bytes of transactions a page holds at most; one
/// larger transaction is a page of its own.
const PAGE_BYTES: i64 = 8 << 20;

impl Store {
    /// At most `limit` sequenced transactions of `ds` right after `after`,
    /// fewer when they are large ([`LogRead::more`] tells whether the log
    /// goes on), in seq order and gap-free: one statement, three when the first page
    /// has a gap (the second read, the retention watermark). A failed read
    /// is [`LogError::Transient`].
    pub async fn follow_log(
        &self,
        ds: &DatasetHandle,
        after: Seq,
        limit: u32,
    ) -> Result<LogRead, LogError> {
        let read = || async {
            log_page(&self.pool, ds.id, after, limit, PAGE_BYTES)
                .await
                .map_err(LogError::Transient)
        };
        let first = read().await?;
        if first_gap(after, &first).is_none() {
            return Ok(first);
        }
        let second = read().await?;
        let Some((at, found)) = first_gap(after, &second) else {
            return Ok(second);
        };
        let through = retention_watermark(&self.pool, ds.id)
            .await
            .map_err(LogError::Transient)?;
        Err(gap_or_pruned((after, at, found), through))
    }
}

/// A gap at `at` (before `found`) in a page read after `after`: pruned
/// when it is the page's start and the retention watermark `through` (the
/// last pruned position, read after the page, so possibly further on)
/// covers every position missing before `found`; corrupt otherwise.
fn gap_or_pruned((after, at, found): (Seq, Seq, Seq), through: i64) -> LogError {
    let missing = after.get() + 1..found.get();
    match u64::try_from(through) {
        Ok(through) if at == after && !missing.is_empty() && through + 1 >= missing.end => {
            LogError::Pruned {
                after: after.get(),
                through,
            }
        }
        _ => LogError::Corrupt(Corruption::LogGap {
            after: at.get(),
            found: found.get(),
        }),
    }
}

/// The first place `page` (read after `after`) is not `after + 1, + 2, …`:
/// the position before it and the one found.
fn first_gap(after: Seq, page: &[LogEntry]) -> Option<(Seq, Seq)> {
    (after.get()..)
        .zip(page)
        .find(|(previous, entry)| entry.seq.get() != previous + 1)
        .map(|(previous, entry)| (Seq::from(previous), entry.seq))
}

#[cfg(test)]
mod tests {
    use super::{first_gap, gap_or_pruned};
    use crate::log::change::{Corruption, LogError};
    use crate::log::{LogEntry, Seq};

    fn page(seqs: &[u64]) -> Vec<LogEntry> {
        seqs.iter()
            .map(|&seq| LogEntry {
                seq: Seq::from(seq),
                txn: "t1".parse().unwrap(),
                committed_at: liberty_core::Timestamp::from_micros(0).unwrap(),
                author: None,
                documents: Vec::new(),
            })
            .collect()
    }

    #[test]
    fn a_gap_is_where_the_next_position_is_not_one_more() {
        let at = |n| Seq::from(n);
        assert_eq!(first_gap(at(3), &page(&[])), None);
        assert_eq!(first_gap(at(3), &page(&[4, 5, 6])), None);
        assert_eq!(first_gap(at(3), &page(&[5])), Some((at(3), at(5))));
        assert_eq!(first_gap(at(3), &page(&[4, 4])), Some((at(4), at(4))));
        assert_eq!(first_gap(at(3), &page(&[4, 6])), Some((at(4), at(6))));
    }

    /// A page that starts right after the watermark, read from before it,
    /// is a pruned stretch; any other jump is corrupt.
    #[test]
    fn a_jump_to_just_past_the_watermark_is_pruned_and_any_other_corrupt() {
        let at = |n| Seq::from(n);
        let pruned = gap_or_pruned((at(3), at(3), at(11)), 10);
        assert!(matches!(
            pruned,
            LogError::Pruned {
                after: 3,
                through: 10
            }
        ));
        // Retention went on between reading the page and the watermark.
        let further = gap_or_pruned((at(3), at(3), at(11)), 15);
        assert!(matches!(
            further,
            LogError::Pruned {
                after: 3,
                through: 15
            }
        ));
        for (gap, through) in [
            ((at(3), at(3), at(12)), 10),
            ((at(3), at(5), at(7)), 10),
            ((at(3), at(3), at(5)), 0),
        ] {
            let error = gap_or_pruned(gap, through);
            assert!(
                matches!(error, LogError::Corrupt(Corruption::LogGap { .. })),
                "{error}"
            );
        }
    }
}
