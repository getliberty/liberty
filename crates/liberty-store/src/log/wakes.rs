//! The tailers' side of the cluster wake-up (`notify`): one `LISTEN` session
//! on [`NOTIFY_CHANNEL`]. A wake-up only says which dataset to read; the
//! log is the truth, and a session lost and re-established is reported, so
//! the caller re-reads everything (notifications sent meanwhile are lost).

use sqlx::PgPool;
use sqlx::postgres::PgListener;

use crate::error::StoreError;
use crate::log::notify::{NOTIFY_CHANNEL, PRESENCE_CHANNEL};

async fn listen_channel(pool: &PgPool, channel: &str) -> Result<PgListener, StoreError> {
    let mut listener = PgListener::connect_with(pool).await?;
    listener.listen(channel).await?;
    Ok(listener)
}

/// A `LISTEN` session on the sequencers' wake-up channel
/// ([`Store::log_wakes`](crate::Store::log_wakes)). It holds one
/// connection of the read pool while it lives.
pub struct LogWakes(PgListener);

/// What one [`LogWakes::next`] saw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LogWake {
    /// The dataset (`DatasetHandle::id`) has new sequenced transactions.
    Dataset(i32),
    /// A payload that is not a dataset id (not sent by a sequencer of
    /// this version): every dataset may have news.
    Unparsable(String),
    /// The session was lost and re-established: wake-ups may be lost, so
    /// every dataset may have news.
    Reconnected,
}

impl LogWakes {
    /// Opens the session on a connection of `pool`.
    pub(crate) async fn open(pool: &PgPool) -> Result<Self, StoreError> {
        Ok(Self(listen_channel(pool, NOTIFY_CHANNEL).await?))
    }

    /// The next wake-up. An error means the session cannot be
    /// re-established now; calling again retries.
    pub async fn next(&mut self) -> Result<LogWake, StoreError> {
        Ok(match self.0.try_recv().await? {
            Some(notification) => {
                let payload = notification.payload();
                match payload.parse() {
                    Ok(dataset) => LogWake::Dataset(dataset),
                    // A payload this node cannot read: the caller wakes
                    // every tailer, so nothing is missed.
                    Err(error) => LogWake::Unparsable(format!("{payload:?}: {error}")),
                }
            }
            None => LogWake::Reconnected,
        })
    }
}

/// A `LISTEN` session on the cross-node Studio live presence channel
/// ([`Store::presence_notifications`](crate::Store::presence_notifications)).
/// Holds one connection of the read pool while it lives.
pub struct PresenceNotifications(PgListener);

/// One item received by [`PresenceNotifications::next`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PresenceNotification {
    /// One cross-node presence envelope payload sent via `pg_notify`.
    Payload(String),
    /// The `LISTEN` connection was lost and re-established.
    Reconnected,
}

impl PresenceNotifications {
    /// Opens the presence `LISTEN` session on a connection of `pool`.
    pub(crate) async fn open(pool: &PgPool) -> Result<Self, StoreError> {
        Ok(Self(listen_channel(pool, PRESENCE_CHANNEL).await?))
    }

    /// Waits for the next cross-node presence notification.
    pub async fn next(&mut self) -> Result<PresenceNotification, StoreError> {
        Ok(match self.0.try_recv().await? {
            Some(notification) => PresenceNotification::Payload(notification.payload().to_owned()),
            None => PresenceNotification::Reconnected,
        })
    }
}
