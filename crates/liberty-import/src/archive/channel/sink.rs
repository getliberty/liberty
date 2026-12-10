//! [`ChannelSink`]: the reader thread's [`ArchiveSink`], sending entries and
//! asset body chunks over [`BoundedQueue`]s to the async consumer, and
//! delivering a reader error to whichever queue the consumer is reading.

use std::ops::ControlFlow;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use bytes::Bytes;
use liberty_assets::ExportedAssetFields;
use liberty_core::AssetId;
use liberty_store::AssetFieldKey;

use super::queue::{ActiveBodySlot, BoundedQueue};
use crate::archive::entry::{ArchiveEntry, ArchiveSink, AssetBody, AssetSection, SectionSink};
use crate::{Error, Result};

/// Bounded queue capacity for one asset body's `Bytes` chunks (backpressure).
pub(in crate::archive) const ASSET_CHUNK_CHANNEL_CAPACITY: usize = 8;

pub(in crate::archive) type QueuedEntry = Result<(Option<AssetSection>, ArchiveEntry)>;

pub(crate) struct ChannelSink {
    entry_queue: Arc<BoundedQueue<QueuedEntry>>,
    active_body: ActiveBodySlot,
    early: Option<AssetSection>,
    current_body: Option<Arc<BoundedQueue<Result<Bytes>>>>,
    cancel: Arc<AtomicBool>,
}

impl ChannelSink {
    pub(crate) const fn new(
        entry_queue: Arc<BoundedQueue<QueuedEntry>>,
        active_body: ActiveBodySlot,
        cancel: Arc<AtomicBool>,
    ) -> Self {
        Self {
            entry_queue,
            active_body,
            early: None,
            current_body: None,
            cancel,
        }
    }

    fn clear_body(&mut self) {
        if let Some(body) = self.current_body.take() {
            body.close_producer();
        }
        *self
            .active_body
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }

    /// Sends `entry`, which holds about `bytes` (the queue is bounded by
    /// `ImportLimits::pipeline_bytes`).
    fn send_entry(&self, entry: ArchiveEntry, bytes: u64) -> ControlFlow<()> {
        let item = Ok((self.early, entry));
        if self.entry_queue.send_weighed(item, bytes).is_err() {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    }

    pub(crate) fn finish(mut self, outcome: Result<()>) -> Option<Error> {
        let unsent = match outcome {
            Ok(()) => None,
            Err(err) if self.cancel.load(Ordering::Acquire) => {
                tracing::debug!(?err, "archive reader stopped after cancellation");
                None
            }
            Err(err) => self.deliver_error(err),
        };
        self.clear_body();
        self.entry_queue.close_producer();
        unsent
    }

    fn deliver_error(&mut self, err: Error) -> Option<Error> {
        let remaining = match self.current_body.take() {
            Some(body) => {
                let res = body.send_blocking(Err(err));
                body.close_producer();
                *self
                    .active_body
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
                match res {
                    Ok(()) | Err(Ok(_)) => return None,
                    Err(Err(unsent)) => unsent,
                }
            }
            None => err,
        };
        if self.cancel.load(Ordering::Acquire) {
            return Some(remaining);
        }
        match self.entry_queue.send_blocking(Err(remaining)) {
            Ok(()) | Err(Ok(_)) => None,
            Err(Err(unsent)) => Some(unsent),
        }
    }
}

impl Drop for ChannelSink {
    fn drop(&mut self) {
        self.clear_body();
        self.entry_queue.close_producer();
    }
}

impl SectionSink for ChannelSink {
    type Target = Self;

    fn section(&mut self, early: Option<AssetSection>) -> &mut Self {
        // Preserve the first violation even when that section has no rows.
        self.early = self.early.or(early);
        self
    }
}

impl ArchiveSink for ChannelSink {
    fn on_document(&mut self, line: u64, offset: u64, raw: String) -> Result<ControlFlow<()>> {
        let bytes = raw.len() as u64;
        Ok(self.send_entry(ArchiveEntry::Document { line, offset, raw }, bytes))
    }

    fn on_asset_fields(
        &mut self,
        key: AssetFieldKey,
        fields: ExportedAssetFields,
        bytes: u64,
    ) -> Result<ControlFlow<()>> {
        Ok(self.send_entry(ArchiveEntry::AssetFields { key, fields }, bytes))
    }

    fn on_asset_start(
        &mut self,
        id: AssetId,
        name: String,
        declared_size: u64,
    ) -> Result<ControlFlow<()>> {
        let body_queue = Arc::new(BoundedQueue::new(ASSET_CHUNK_CHANNEL_CAPACITY));
        *self
            .active_body
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Arc::clone(&body_queue));
        // The body streams through its own bounded queue: the entry weighs
        // nothing in the byte budget.
        let entry = ArchiveEntry::Asset {
            id,
            name,
            declared_size,
            body: AssetBody::new(Arc::clone(&body_queue)),
        };
        let flow = self.send_entry(entry, 0);
        if flow.is_continue() {
            self.current_body = Some(body_queue);
        } else {
            self.clear_body();
        }
        Ok(flow)
    }

    fn on_asset_chunk(&mut self, chunk: &[u8]) -> Result<ControlFlow<()>> {
        if let Some(body) = self.current_body.as_ref()
            && body
                .send_blocking(Ok(Bytes::copy_from_slice(chunk)))
                .is_err()
        {
            self.clear_body();
            if self.entry_queue.is_consumer_closed() {
                return Ok(ControlFlow::Break(()));
            }
        }
        Ok(ControlFlow::Continue(()))
    }

    fn on_asset_end(&mut self) -> Result<ControlFlow<()>> {
        self.clear_body();
        Ok(ControlFlow::Continue(()))
    }
}
