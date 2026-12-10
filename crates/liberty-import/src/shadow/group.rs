//! Contiguous one-based transaction-group accumulator shared by offline
//! shadow rehearsal (`shadow::events`) and the live continuous mirror daemon.
//!
//! A full-dataset listener emits one SSE `mutation` event per changed document
//! in a transaction (`transactionCurrentEvent = 1..=transactionTotalEvents`).
//! Memory is bounded by `chunk_bytes` (never by the source's claimed total).

use std::collections::HashSet;

use liberty_core::{DocumentId, TransactionId};
use liberty_wire::MutationEvent;

/// One complete contiguous transaction group whose events passed contiguity,
/// cursor-validity, duplicate-document, and byte-budget checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletedTransactionGroup {
    /// The source transaction id.
    pub transaction: TransactionId,
    /// Ordered SSE `eventId`s of every event in the group (1..=total).
    pub cursors: Vec<String>,
}

impl CompletedTransactionGroup {
    /// The final event's SSE `eventId`, used as the atomic resume cursor.
    pub fn last_event_id(&self) -> Option<&str> {
        self.cursors.last().map(String::as_str)
    }
}

/// Accumulates contiguous 1-based listener mutation events into complete
/// transaction groups, bounded by `chunk_limit` source bytes.
#[derive(Debug)]
pub struct TransactionGroupAccumulator {
    chunk_limit: u64,
    active: Option<ActiveGroup>,
}

#[derive(Debug)]
struct ActiveGroup {
    transaction: TransactionId,
    total: u32,
    seen: HashSet<DocumentId>,
    cursors: Vec<String>,
    remaining_bytes: u64,
}

impl TransactionGroupAccumulator {
    /// Creates an accumulator that refuses any single transaction group larger
    /// than `chunk_limit` bytes.
    pub fn new(chunk_limit: u64) -> Self {
        Self {
            chunk_limit,
            active: None,
        }
    }

    /// Whether a multi-event transaction group is currently open and waiting
    /// for its remaining events.
    pub fn has_incomplete(&self) -> bool {
        self.active.is_some()
    }

    /// Validates and records one `MutationEvent` of `payload_bytes` bytes.
    /// Returns `Ok(Some(group))` when `transactionCurrentEvent == transactionTotalEvents`.
    pub fn accept(
        &mut self,
        event: &MutationEvent,
        payload_bytes: u64,
    ) -> Result<Option<CompletedTransactionGroup>, &'static str> {
        let group = self.active.get_or_insert_with(|| ActiveGroup {
            transaction: event.transaction_id.clone(),
            total: event.transaction_total_events,
            seen: HashSet::new(),
            cursors: Vec::new(),
            remaining_bytes: self.chunk_limit,
        });
        if event.transaction_id != group.transaction
            || event.transaction_total_events != group.total
            || event.transaction_current_event as usize != group.seen.len() + 1
            || group.total == 0
        {
            return Err("expected contiguous one-based events in a complete transaction");
        }
        // A blank SSE id clears resume state. Line breaks and NUL cannot
        // survive an SSE id field. Otherwise the value is opaque.
        if event.event_id.is_empty() || event.event_id.contains(['\0', '\n', '\r']) {
            return Err("unusable event ID, capture a new baseline");
        }
        group.remaining_bytes = group
            .remaining_bytes
            .checked_sub(payload_bytes)
            .ok_or("transaction exceeds the import chunk limit")?;
        if !group.seen.insert(event.document_id.clone()) {
            return Err("repeated document within a transaction");
        }
        group.cursors.push(event.event_id.clone());
        if event.transaction_current_event == group.total {
            let done = self
                .active
                .take()
                .ok_or("missing active transaction group")?;
            return Ok(Some(CompletedTransactionGroup {
                transaction: done.transaction,
                cursors: done.cursors,
            }));
        }
        Ok(None)
    }
}
