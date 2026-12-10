//! The reader thread's hand-off to its consumer.
//!
//! - `queue`: [`BoundedQueue`], a cancellable bounded SPSC queue.
//! - `sink`: [`ChannelSink`], the reader's [`super::entry::ArchiveSink`] over
//!   those queues.

mod queue;
mod sink;

pub(super) use queue::{ActiveBodySlot, BoundedQueue};
pub(super) use sink::{ASSET_CHUNK_CHANNEL_CAPACITY, ChannelSink, QueuedEntry};
