//! One sequenced transaction as the listener and history read it.

use std::sync::Arc;

use liberty_core::{DocumentId, Rev, Timestamp, TransactionId};

use crate::log::Seq;

/// A sequenced transaction ([`Store::log_since`](crate::Store::log_since)).
#[derive(Debug, Clone)]
pub struct LogEntry {
    /// Its position in the dataset's log.
    pub seq: Seq,
    /// Its id (every written document's new `_rev`).
    pub txn: TransactionId,
    /// When it committed (every written document's `updated_at`).
    pub committed_at: Timestamp,
    /// Who committed it (`None`: an import without an author).
    pub author: Option<String>,
    /// The documents it wrote, in id order (byte order): the order events
    /// of one transaction are delivered in, on every node.
    pub documents: Vec<LogDocument>,
}

/// A page of the log ([`Store::follow_log`](crate::Store::follow_log)); it
/// reads as its entries.
#[derive(Debug, Clone, Default)]
pub struct LogRead {
    /// The transactions, in seq order.
    pub entries: Vec<LogEntry>,
    /// Whether to read on at once: the page ended at its row or byte
    /// limit, not at the end of the log. A page's length does not tell.
    pub more: bool,
}

impl std::ops::Deref for LogRead {
    type Target = [LogEntry];

    fn deref(&self) -> &[LogEntry] {
        &self.entries
    }
}

/// One document a sequenced transaction wrote.
#[derive(Debug, Clone)]
pub struct LogDocument {
    /// The document.
    pub id: DocumentId,
    /// Its `_rev` before the transaction; `None` if it did not exist.
    pub previous_rev: Option<Rev>,
    /// The transaction's mutations as executed that name this document,
    /// as stored JSON text (an array; compact, no newline).
    pub mutations: Arc<str>,
    /// This document's effects, `{"apply":[…],"revert":[…]}` (mendoza),
    /// as stored JSON text (compact, no newline).
    pub effects: Arc<str>,
}
