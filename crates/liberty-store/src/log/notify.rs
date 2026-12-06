//! The cluster wake-up after a sequencer cycle stamped transactions (W4
//! brief §2.3): `NOTIFY liberty, '<dataset_id>'`, in its own autocommit
//! statement after the cycle (never inside it, and never by a
//! writer). The payload is a routing hint, never data: a listener's tailer
//! reads `seq > cursor` from the log and also polls, so a lost notify
//! delays delivery by at most one poll.

use sqlx::PgPool;

use crate::sqlstate::ErrorType;

/// The channel every sequencer notifies and every tailer listens on.
pub(crate) const NOTIFY_CHANNEL: &str = "liberty";

/// The channel nodes use to fan out Studio live presence events across the cluster.
pub(crate) const PRESENCE_CHANNEL: &str = "liberty_presence";

/// Sends one `pg_notify(channel, payload)` statement on `pool`.
pub(crate) async fn send(pool: &PgPool, channel: &str, payload: &str) -> Result<(), sqlx::Error> {
    sqlx::query!("SELECT pg_notify($1, $2)", channel, payload)
        .execute(pool)
        .await?;
    Ok(())
}

/// Notifies [`NOTIFY_CHANNEL`] that dataset `ds` has new sequenced
/// transactions. A failure is logged at `error` and not retried: the
/// tailers' poll is the safety net (W5).
pub(crate) async fn wake(pool: &PgPool, ds: i32) {
    let payload = ds.to_string();
    if let Err(error) = send(pool, NOTIFY_CHANNEL, &payload).await {
        tracing::error!(
            dataset = ds,
            error.type = %ErrorType::of(&error),
            %error,
            "notifying listeners failed; tailers pick the transactions up at their next poll"
        );
    }
}
