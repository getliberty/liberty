//! The log side of [`Store`]: reading the sequenced log (on the read pool:
//! the sequencer pool's few connections stay for stamping), the sweeper the
//! server runs, and the halted-dataset count.

use liberty_core::{DocumentId, TransactionId};
use liberty_value::Value;

use crate::catalog::DatasetHandle;
use crate::error::StoreError;
use crate::log::{
    LogEntry, LogWakes, PRESENCE_CHANNEL, PresenceNotifications, Seq, SequencerSweeper,
    document_after, log_head, log_page, send_notify, seq_of,
};
use crate::store::Store;

impl Store {
    /// At most `limit` sequenced transactions of `ds` after `after`, in
    /// seq order, however large: one statement. A consumer that keeps up
    /// with the log reads bounded pages ([`Store::follow_log`]).
    pub async fn log_since(
        &self,
        ds: &DatasetHandle,
        after: Seq,
        limit: u32,
    ) -> Result<Vec<LogEntry>, StoreError> {
        let read = log_page(&self.pool, ds.id, after, limit, i64::MAX).await?;
        Ok(read.entries)
    }

    /// The log position of transaction `txn` of `ds`: `None` while it waits
    /// to be sequenced, or if there is none.
    pub async fn seq_of(
        &self,
        ds: &DatasetHandle,
        txn: &TransactionId,
    ) -> Result<Option<Seq>, StoreError> {
        seq_of(&self.pool, ds.id, txn).await
    }

    /// The newest position of `ds`'s log ([`Seq::ORIGIN`] when empty): a
    /// listener tailer starts there.
    pub async fn log_head(&self, ds: &DatasetHandle) -> Result<Seq, StoreError> {
        log_head(&self.pool, ds.id).await
    }

    /// The body transaction `txn`, sequenced at `seq`, wrote for document
    /// `id` of `ds`; `None` when it deleted it. One statement: the current
    /// row rolled back through the later transactions' `revert` effects.
    pub async fn document_after(
        &self,
        ds: &DatasetHandle,
        id: &DocumentId,
        seq: Seq,
        txn: &TransactionId,
    ) -> Result<Option<Value>, StoreError> {
        document_after(&self.pool, ds.id, id, seq, txn).await
    }

    /// The same historical proof as [`Self::document_after`] for each id,
    /// in request order, in one statement. The caller bounds each batch.
    pub async fn documents_after(
        &self,
        ds: &DatasetHandle,
        ids: &[&DocumentId],
        seq: Seq,
        txn: &TransactionId,
    ) -> Result<Vec<Option<Value>>, StoreError> {
        super::documents_after(&self.pool, ds.id, ids, seq, txn).await
    }

    /// A `LISTEN` session on the sequencers' wake-up channel (one read-pool
    /// connection while it lives): the listener hub's wake task.
    pub async fn log_wakes(&self) -> Result<LogWakes, StoreError> {
        LogWakes::open(self.pool.raw()).await
    }

    /// A `LISTEN` session on the cross-node Studio live presence channel
    /// (one read-pool connection while it lives).
    pub async fn presence_notifications(&self) -> Result<PresenceNotifications, StoreError> {
        PresenceNotifications::open(self.pool.raw()).await
    }

    /// Broadcasts one cross-node presence envelope payload via `pg_notify`.
    pub async fn notify_presence(&self, payload: &str) -> Result<(), StoreError> {
        send_notify(self.pool.raw(), PRESENCE_CHANNEL, payload).await?;
        Ok(())
    }

    /// How many datasets' log stamping halted on this node after a chain
    /// violation (`OL900`): the `liberty.sequencer.halted` gauge. Not 0
    /// means an operator must act (`deploy/README.md`, "Sequencing
    /// halted").
    pub fn halted_datasets(&self) -> i64 {
        self.writer.sequencer.halted()
    }

    /// This node's sweeper: each pass stamps the transactions no sequencer
    /// scheduled (a node that committed them may be gone). The server
    /// creates it once and runs a pass every `WriteLimits::sweeper_period`.
    pub fn sequencer_sweeper(&self) -> SequencerSweeper {
        SequencerSweeper::new(self.writer.sequencer.clone(), &self.writer.options.write)
    }

    /// Stamps pending transactions for `ds` synchronously and flushes WAL so
    /// immediate `/data/listen` and `/data/history` reads see every committed
    /// transaction at once.
    pub async fn flush_sequencer(&self, ds: &DatasetHandle) -> Result<(), StoreError> {
        self.writer.sequencer.flush(ds.id).await
    }
}
