//! One sequencer cycle (`liberty_write.sequence_led`, migrations 0124 and
//! 0126) and its typed outcome: how many transactions it stamped, what it
//! did to the dataset's sequencing lease, and post-commit WAL publication
//! (`liberty_write.publish_sequenced`). Decision
//! 2026-12-18-lead-busy-dataset-sequencing; decision
//! 2026-12-19-async-sequencer-durable-watermark. Human review: concurrency.

use std::time::Duration;

use sqlx::PgPool;
use uuid::Uuid;

use crate::log::notify::wake;
use crate::sqlstate::is_chain_violation;

/// Wait before an idle drain forces a WAL flush for unflushed async stamps:
/// on a busy dataset another commit or synchronous writer flush arrives well
/// within 5 ms; on a quiet dataset the flush runs promptly without waiting
/// for `wal_writer_delay` (200 ms) or the tailer safety poll (1 s).
pub(super) const IDLE_FLUSH_COALESCE: Duration = Duration::from_millis(5);

/// Records the post-commit WAL insert LSN for committed async cycles of `ds`,
/// flushes WAL when `flush` is true and rows remain unflushed, prunes rows
/// confirmed on disk, wakes listeners if new durable stamps exist, and
/// returns whether any async cycle still awaits WAL flush.
pub(super) async fn publish_and_wake(
    pool: &PgPool,
    ds: i32,
    forced: bool,
    stamped: i64,
    flush: bool,
) -> Result<bool, sqlx::Error> {
    let row = sqlx::query!(
        r#"SELECT newly_durable AS "newly_durable!", unflushed AS "unflushed!"
             FROM liberty_write.publish_sequenced($1, $2)"#,
        ds,
        flush,
    )
    .fetch_one(pool)
    .await?;
    if row.newly_durable || (forced && stamped > 0) {
        wake(pool, ds).await;
    }
    Ok(row.unflushed)
}

/// What a cycle did to its dataset's sequencing lease.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Lease {
    /// Another node's lease is live: nothing was done and no lock taken.
    /// Its holder runs a cycle after this read, so this node's commits are
    /// stamped without it.
    Deferred,
    /// Stamped and holds the lease: this node promised another cycle.
    Leading,
    /// Held the lease, stamped nothing and released it: this node
    /// promised one more cycle (it covers commits of nodes that deferred
    /// just before the release).
    Released,
    /// Ran without the lease.
    Unleased,
}

impl Lease {
    /// The SQL function's `lease` column. Any other value is a decode
    /// error: the schema and this binary disagree.
    fn parse(lease: &str) -> Result<Self, sqlx::Error> {
        match lease {
            "deferred" => Ok(Self::Deferred),
            "leading" => Ok(Self::Leading),
            "released" => Ok(Self::Released),
            "none" => Ok(Self::Unleased),
            other => Err(sqlx::Error::Decode(
                format!("liberty_write.sequence_led returned an unknown lease outcome {other:?}")
                    .into(),
            )),
        }
    }

    /// Whether this node promised another cycle.
    pub(super) const fn runs_again(self) -> bool {
        matches!(self, Self::Leading | Self::Released)
    }
}

/// How one cycle ended.
pub(super) enum Cycle {
    /// Stamped this many transactions, with this effect on the lease.
    Stamped(i64, Lease),
    /// The assertion fired: nothing stamped, stamping must stop.
    ChainViolation(sqlx::Error),
    /// Any other failure: retry.
    Failed(sqlx::Error),
}

/// Who runs a cycle and how.
#[derive(Debug, Clone, Copy)]
pub(super) struct CycleArgs {
    /// This node's id in the lease.
    pub(super) node: Uuid,
    /// Pending transactions one cycle stamps at most.
    pub(super) batch: u16,
    /// How long a claimed or renewed lease lasts.
    pub(super) lease: Duration,
}

impl CycleArgs {
    /// One `liberty_write.sequence_led` call: one statement, one
    /// connection. `force`: never defer to another node's lease (the
    /// sweeper and synchronous flushes).
    pub(super) async fn run(self, pool: &PgPool, ds: i32, force: bool) -> Cycle {
        let result = sqlx::query!(
            r#"SELECT stamped AS "stamped!", lease AS "lease!"
                 FROM liberty_write.sequence_led($1, $2, $3, $4, $5)"#,
            ds,
            i32::from(self.batch),
            self.node,
            self.lease.as_secs_f64(),
            force
        )
        .fetch_one(pool)
        .await
        .and_then(|row| Ok((row.stamped, Lease::parse(&row.lease)?)));
        match result {
            Ok((stamped, lease)) => Cycle::Stamped(stamped, lease),
            Err(error) if is_chain_violation(&error) => Cycle::ChainViolation(error),
            Err(error) => Cycle::Failed(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use sqlx::PgPool;
    use sqlx::postgres::PgListener;

    use super::{Lease, publish_and_wake};
    use crate::log::notify::NOTIFY_CHANNEL;

    /// Every outcome the SQL function returns parses; anything else is an
    /// error, never a guess.
    #[test]
    fn lease_outcomes_parse_exactly() {
        assert_eq!(Lease::parse("deferred").unwrap(), Lease::Deferred);
        assert_eq!(Lease::parse("leading").unwrap(), Lease::Leading);
        assert_eq!(Lease::parse("released").unwrap(), Lease::Released);
        assert_eq!(Lease::parse("none").unwrap(), Lease::Unleased);
        assert!(Lease::parse("Leading").is_err());
        assert!(Lease::runs_again(Lease::Leading) && Lease::runs_again(Lease::Released));
        assert!(!Lease::runs_again(Lease::Deferred) && !Lease::runs_again(Lease::Unleased));
    }

    async fn woke_for(
        pool: &PgPool,
        listener: &mut PgListener,
        ds: i32,
        forced: bool,
        stamped: i64,
    ) -> bool {
        let unflushed = publish_and_wake(pool, ds, forced, stamped, false)
            .await
            .unwrap();
        assert!(!unflushed);
        sqlx::query("SELECT pg_notify($1, 'sentinel')")
            .bind(NOTIFY_CHANNEL)
            .execute(pool)
            .await
            .unwrap();
        let target = ds.to_string();
        let mut saw_target = false;
        loop {
            let note = listener.recv().await.unwrap();
            if note.payload() == "sentinel" {
                return saw_target;
            }
            if note.payload() == target {
                saw_target = true;
            }
        }
    }

    /// Without newly durable guard rows, `publish_and_wake` wakes listeners
    /// only when a forced synchronous cycle stamped at least one transaction.
    #[sqlx::test]
    async fn publish_and_wake_wakes_only_on_newly_durable_or_forced_stamps(pool: PgPool) {
        let mut listener = PgListener::connect_with(&pool).await.unwrap();
        listener.listen(NOTIFY_CHANNEL).await.unwrap();
        assert!(!woke_for(&pool, &mut listener, 42, false, 1).await);
        assert!(!woke_for(&pool, &mut listener, 42, true, 0).await);
        assert!(woke_for(&pool, &mut listener, 42, true, 1).await);
    }
}
