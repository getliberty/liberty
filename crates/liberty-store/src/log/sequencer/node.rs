//! [`Sequencer`]: this node's per-dataset workers, what wakes them, and
//! the loop that runs cycles until the node owes none (the module header
//! of `log::sequencer` has the protocol). Human review: concurrency.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use futures_util::FutureExt as _;
use liberty_core::{Backoff, Jitter, WriteLimits};
use sqlx::PgPool;
use tokio::sync::Notify;
use uuid::Uuid;

use super::cycle::{Cycle, CycleArgs, IDLE_FLUSH_COALESCE, Lease, publish_and_wake};
use crate::sqlstate::ErrorType;

/// The wait before a failed cycle runs again: 50 ms doubling to 1 s, with
/// equal jitter (every node's workers fail together when the database
/// does, and the advisory lock would serialize them again in step).
const RETRY: Backoff =
    Backoff::doubling(Duration::from_millis(50), Duration::from_secs(1)).with_jitter(Jitter::Equal);

/// The sequencer of one node. Cheap to clone.
#[derive(Debug, Clone)]
pub(crate) struct Sequencer(Arc<Inner>);

#[derive(Debug)]
struct Inner {
    pool: PgPool,
    limits: WriteLimits,
    cycle: CycleArgs,
    workers: Mutex<HashMap<i32, Worker>>,
}

#[derive(Debug)]
enum Worker {
    /// Running; its [`Wake`] holds the dirty flag.
    Running(Arc<Wake>),
    /// Stopped by a chain violation until the process restarts.
    Halted,
}

/// A running worker's wake-up: the dirty flag (the `Notify` permit) and
/// whether its next cycle must not defer to another node's lease.
#[derive(Debug, Default)]
struct Wake {
    notify: Notify,
    forced: AtomicBool,
}

impl Wake {
    fn ring(&self, forced: bool) {
        if forced {
            self.forced.store(true, Ordering::Release);
        }
        self.notify.notify_one();
    }

    fn take_forced(&self) -> bool {
        self.forced.swap(false, Ordering::AcqRel)
    }

    /// Consumes a queued wake permit if one arrived while a cycle ran.
    fn take_pending(&self) -> bool {
        self.notify.notified().now_or_never().is_some()
    }
}

impl Sequencer {
    /// A sequencer stamping through `pool` (the sequencer pool), as a node
    /// with a fresh lease id.
    pub(crate) fn new(pool: PgPool, limits: &WriteLimits) -> Self {
        Self(Arc::new(Inner {
            pool,
            limits: *limits,
            cycle: CycleArgs {
                node: Uuid::now_v7(),
                batch: limits.sequencer_batch,
                lease: limits.sequencer_lease,
            },
            workers: Mutex::new(HashMap::new()),
        }))
    }

    /// The pool cycles, the sweeper and notifies run on.
    pub(crate) fn pool(&self) -> &PgPool {
        &self.0.pool
    }

    /// Asks for a cycle of dataset `ds` soon, without waiting for it.
    /// O(1); starts the dataset's task if none runs.
    ///
    /// # Panics
    ///
    /// Outside a tokio runtime (it may spawn the task).
    pub(crate) fn schedule(&self, ds: i32) {
        self.ring(ds, false);
    }

    /// [`Self::schedule`] for a cycle that does not defer to another
    /// node's lease: the sweeper's, for a transaction that waited too long
    /// (its leader may be gone).
    pub(crate) fn force(&self, ds: i32) {
        self.ring(ds, true);
    }

    fn ring(&self, ds: i32, forced: bool) {
        let mut workers = self.workers();
        match workers.get(&ds) {
            Some(Worker::Running(wake)) => wake.ring(forced),
            Some(Worker::Halted) => {}
            None => {
                let wake = Arc::new(Wake::default());
                wake.ring(forced);
                workers.insert(ds, Worker::Running(Arc::clone(&wake)));
                tokio::spawn(self.clone().run(ds, wake));
            }
        }
    }

    /// How many datasets halted on this node, as the gauge reports it
    /// (O(datasets with a worker)).
    pub(crate) fn halted(&self) -> i64 {
        let workers = self.workers();
        workers
            .values()
            .filter(|worker| matches!(worker, Worker::Halted))
            .fold(0, |count, _| count + 1)
    }

    /// Whether dataset `ds` halted on this node.
    pub(crate) fn is_halted(&self, ds: i32) -> bool {
        matches!(self.workers().get(&ds), Some(Worker::Halted))
    }

    /// Stamps pending transactions for dataset `ds` synchronously and
    /// guarantees their WAL flush so an immediate history read (such as
    /// `release.unarchive` right after `release.archive`) sees them at once.
    /// Its cycles never defer.
    pub(crate) async fn flush(&self, ds: i32) -> Result<(), crate::error::StoreError> {
        loop {
            match self.cycle(ds, true).await {
                Cycle::Stamped(stamped, lease) => {
                    let runs_again = self.runs_again(stamped, lease);
                    publish_and_wake(&self.0.pool, ds, true, stamped, !runs_again).await?;
                    if !runs_again {
                        return Ok(());
                    }
                }
                Cycle::ChainViolation(error) => {
                    self.workers().insert(ds, Worker::Halted);
                    return Err(error.into());
                }
                Cycle::Failed(error) => return Err(error.into()),
            }
        }
    }

    // The map's critical sections only insert, remove and notify: none
    // can panic, so a poisoned lock still holds a consistent map.
    fn workers(&self) -> std::sync::MutexGuard<'_, HashMap<i32, Worker>> {
        self.0
            .workers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    async fn run(self, ds: i32, wake: Arc<Wake>) {
        loop {
            tokio::select! {
                () = wake.notify.notified() => {}
                () = tokio::time::sleep(self.0.limits.sequencer_idle_exit) => {
                    if self.retire(ds, &wake) {
                        return;
                    }
                    continue;
                }
            }
            if !self.drain(ds, &wake).await {
                self.workers().insert(ds, Worker::Halted);
                return;
            }
        }
    }

    /// Runs cycles until this node owes none and its async stamps are
    /// flushed. `false`: the dataset must stop stamping.
    async fn drain(&self, ds: i32, wake: &Wake) -> bool {
        let mut retry = RETRY.retry();
        let mut unflushed = false;
        loop {
            let forced = wake.take_forced();
            match self.cycle(ds, forced).await {
                Cycle::Stamped(stamped, lease) => {
                    retry.reset();
                    if lease == Lease::Deferred {
                        if !unflushed || self.finish_idle_flush(ds, wake, &mut retry).await {
                            return true;
                        }
                        continue;
                    }
                    let runs_again = self.runs_again(stamped, lease) || wake.take_pending();
                    if stamped > 0 || unflushed {
                        match publish_and_wake(&self.0.pool, ds, forced, stamped, false).await {
                            Ok(still) => unflushed = still,
                            Err(error) => {
                                unflushed = true;
                                self.retry_sleep(ds, retry.next_delay(), "publish", &error)
                                    .await;
                                continue;
                            }
                        }
                    }
                    if runs_again {
                        continue;
                    }
                    if !unflushed || self.finish_idle_flush(ds, wake, &mut retry).await {
                        return true;
                    }
                }
                Cycle::ChainViolation(error) => {
                    tracing::error!(dataset = ds, error.type = %ErrorType::of(&error), "sequencing halted: chain violation (OL900); this dataset's commits are refused on this node until an operator restarts it (runbook: Sequencing halted)");
                    return false;
                }
                Cycle::Failed(error) => {
                    if forced {
                        wake.forced.store(true, Ordering::Release);
                    }
                    self.retry_sleep(ds, retry.next_delay(), "cycle", &error)
                        .await;
                }
            }
        }
    }

    /// Waits briefly for another commit or synchronous writer flush; if none
    /// arrives, flushes WAL and wakes listeners (`true`: drain complete).
    async fn finish_idle_flush(
        &self,
        ds: i32,
        wake: &Wake,
        retry: &mut liberty_core::Retry<liberty_core::ThreadRandom>,
    ) -> bool {
        tokio::select! {
            () = wake.notify.notified() => return false,
            () = tokio::time::sleep(IDLE_FLUSH_COALESCE) => {}
        }
        match publish_and_wake(&self.0.pool, ds, false, 0, true).await {
            Ok(_) => true,
            Err(error) => {
                self.retry_sleep(ds, retry.next_delay(), "flush", &error)
                    .await;
                false
            }
        }
    }

    fn runs_again(&self, stamped: i64, lease: Lease) -> bool {
        stamped >= i64::from(self.0.limits.sequencer_batch) || lease.runs_again()
    }

    async fn retry_sleep(&self, ds: i32, delay: Duration, step: &'static str, error: &sqlx::Error) {
        tracing::error!(dataset = ds, step, error.type = %ErrorType::of(error), retry_in = ?delay, "sequencer step failed");
        tokio::time::sleep(delay).await;
    }

    async fn cycle(&self, ds: i32, forced: bool) -> Cycle {
        self.0.cycle.run(&self.0.pool, ds, forced).await
    }

    /// Removes this task's entry unless a schedule arrived meanwhile
    /// (checked under the lock `schedule` notifies under, so no permit is
    /// lost). `true`: the task may exit.
    fn retire(&self, ds: i32, wake: &Arc<Wake>) -> bool {
        let mut workers = self.workers();
        if wake.notify.notified().now_or_never().is_some() {
            wake.notify.notify_one();
            return false;
        }
        if let Some(Worker::Running(current)) = workers.get(&ds)
            && Arc::ptr_eq(current, wake)
        {
            workers.remove(&ds);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use liberty_core::WriteLimits;
    use sqlx::PgPool;
    use sqlx::postgres::PgPoolOptions;

    use super::{RETRY, Sequencer, Wake};

    fn waits(pick: fn(Duration) -> Duration) -> Vec<Duration> {
        let mut retry = RETRY.retry_with(pick);
        (0..7).map(|_| retry.next_delay()).collect()
    }

    /// The retry schedule of a failed cycle: 50 ms doubling to 1 s (the
    /// ceilings), each wait drawn from the upper half of its ceiling.
    #[test]
    fn a_failed_cycle_backs_off_from_50_ms_to_1_s() {
        let ms = Duration::from_millis;
        assert_eq!(
            waits(|span| span),
            [
                ms(50),
                ms(100),
                ms(200),
                ms(400),
                ms(800),
                ms(1_000),
                ms(1_000)
            ]
        );
        assert_eq!(
            waits(|_| Duration::ZERO),
            [ms(25), ms(50), ms(100), ms(200), ms(400), ms(500), ms(500)]
        );
    }

    /// A queued wake permit is consumed once and never replayed.
    #[test]
    fn wake_take_pending_consumes_a_queued_permit() {
        let wake = Wake::default();
        assert!(!wake.take_pending());
        wake.ring(false);
        assert!(wake.take_pending());
        assert!(!wake.take_pending());
    }

    /// A failed step waits for its backoff delay instead of hot-looping.
    #[tokio::test]
    async fn retry_sleep_waits_for_the_requested_delay() {
        let pool = PgPoolOptions::new()
            .connect_lazy("postgres://localhost/liberty_unused")
            .unwrap();
        let seq = Sequencer::new(pool, &WriteLimits::DEFAULT);
        let delay = Duration::from_millis(25);
        let started = Instant::now();
        seq.retry_sleep(1, delay, "test", &sqlx::Error::RowNotFound)
            .await;
        assert!(started.elapsed() >= Duration::from_millis(20));
    }

    /// `flush` drains every pending batch until nothing remains.
    #[sqlx::test]
    async fn flush_drains_all_pending_batches(pool: PgPool) {
        let mut limits = WriteLimits::DEFAULT;
        limits.sequencer_batch = 1;
        let seq = Sequencer::new(pool.clone(), &limits);
        for (lsn, txn) in [("0/1", "t1"), ("0/2", "t2")] {
            sqlx::query(
                "INSERT INTO public.txn_log
                     (dataset_id, txn_id, committed_at, mutations, effects)
                 VALUES (7, $1, '2026-01-01T00:00:00Z', '[]', '[]')",
            )
            .bind(txn)
            .execute(&pool)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO public.txn_index
                     (dataset_id, txn_id, committed_at, hint_lsn, doc_ids, prev_revs)
                 VALUES (7, $2, '2026-01-01T00:00:00Z', $1::pg_lsn, '{}', '{}')",
            )
            .bind(lsn)
            .bind(txn)
            .execute(&pool)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO public.txn_pending (dataset_id, hint_lsn, txn_id)
                 VALUES (7, $1::pg_lsn, $2)",
            )
            .bind(lsn)
            .bind(txn)
            .execute(&pool)
            .await
            .unwrap();
        }
        seq.flush(7).await.unwrap();
        let counts: (i64, i64) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM public.txn_pending WHERE dataset_id = 7),
                    (SELECT count(*) FROM public.txn_seq WHERE dataset_id = 7)",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(counts, (0, 2));
    }

    /// On its final cycle, `flush` passes `p_flush = true` (and `false` on
    /// intermediate batches) and prunes guard rows ahead of `flush_lsn`.
    #[sqlx::test]
    async fn flush_forces_wal_flush_for_pending_guards(pool: PgPool) {
        sqlx::raw_sql(
            "CREATE TABLE public.test_publish_calls (id serial PRIMARY KEY, flush boolean NOT NULL);
             ALTER FUNCTION liberty_write.publish_sequenced(int, boolean)
                 RENAME TO publish_sequenced_real;
             CREATE FUNCTION liberty_write.publish_sequenced(
                 p_ds int, p_flush boolean, OUT newly_durable boolean, OUT unflushed boolean
             ) LANGUAGE plpgsql VOLATILE AS $$
             BEGIN
               INSERT INTO public.test_publish_calls (flush) VALUES (p_flush);
               SELECT p.newly_durable, p.unflushed INTO newly_durable, unflushed
                 FROM liberty_write.publish_sequenced_real(p_ds, p_flush) AS p;
             END $$;",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO public.sequencer_pending_flush (dataset_id, lo_seq, hi_seq, commit_lsn)
             VALUES (8, 10, 10, pg_current_wal_insert_lsn() + 1)",
        )
        .execute(&pool)
        .await
        .unwrap();
        let seq = Sequencer::new(pool.clone(), &WriteLimits::DEFAULT);
        tokio::time::timeout(Duration::from_secs(5), seq.flush(8))
            .await
            .expect("flush must terminate when no batches remain")
            .unwrap();
        let calls: Vec<bool> =
            sqlx::query_scalar("SELECT flush FROM public.test_publish_calls ORDER BY id")
                .fetch_all(&pool)
                .await
                .unwrap();
        let remaining: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM public.sequencer_pending_flush WHERE dataset_id = 8",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(calls, [true]);
        assert_eq!(remaining, 0);
    }

    /// When a cycle stamps nothing and nothing is marked unflushed, `drain`
    /// returns immediately without running `publish_and_wake` or `finish_idle_flush`.
    #[sqlx::test]
    async fn drain_skips_publish_and_idle_flush_when_idle_and_flushed(pool: PgPool) {
        let seq = Sequencer::new(pool.clone(), &WriteLimits::DEFAULT);
        sqlx::query(
            "INSERT INTO public.sequencer_pending_flush (dataset_id, lo_seq, hi_seq)
             VALUES (9, 1, 1)",
        )
        .execute(&pool)
        .await
        .unwrap();
        let ok = tokio::time::timeout(Duration::from_secs(5), seq.drain(9, &Wake::default()))
            .await
            .expect("drain must terminate when idle and flushed");
        assert!(ok);
        let untouched: Option<bool> = sqlx::query_scalar(
            "SELECT commit_lsn IS NULL FROM public.sequencer_pending_flush
             WHERE dataset_id = 9 AND hi_seq = 1",
        )
        .fetch_optional(&pool)
        .await
        .unwrap();
        assert_eq!(untouched, Some(true));
    }

    /// After the idle coalesce wait, `finish_idle_flush` forces a WAL flush,
    /// clears pending guard rows, and reports completion (`true`).
    #[sqlx::test]
    async fn finish_idle_flush_flushes_pending_guard_and_returns_true(pool: PgPool) {
        let seq = Sequencer::new(pool.clone(), &WriteLimits::DEFAULT);
        sqlx::query(
            "INSERT INTO public.sequencer_pending_flush (dataset_id, lo_seq, hi_seq, commit_lsn)
             VALUES (11, 1, 1, pg_current_wal_insert_lsn() + 1)",
        )
        .execute(&pool)
        .await
        .unwrap();
        let mut retry = RETRY.retry();
        assert!(
            seq.finish_idle_flush(11, &Wake::default(), &mut retry)
                .await
        );
        let remaining: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM public.sequencer_pending_flush WHERE dataset_id = 11",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(remaining, 0);
    }

    /// Finding 7: if an earlier cycle stamped async rows (`unflushed == true`)
    /// and the next cycle defers to another node's lease (`Lease::Deferred`),
    /// `drain` MUST flush those pending guard rows before returning instead of
    /// leaving them waiting for the sweeper or `wal_writer_delay`.
    #[sqlx::test]
    async fn drain_flushes_unflushed_stamps_before_returning_on_deferred(pool: PgPool) {
        sqlx::raw_sql(
            "CREATE TABLE public.test_seq_calls (id serial PRIMARY KEY);
             ALTER FUNCTION liberty_write.sequence_led(int, int, uuid, double precision, boolean)
                 RENAME TO sequence_led_real;
             CREATE FUNCTION liberty_write.sequence_led(
                 p_ds int, p_batch int, p_node uuid, p_lease double precision, p_force boolean,
                 OUT stamped bigint, OUT lease text
             ) LANGUAGE plpgsql VOLATILE AS $$
             DECLARE v_call int;
             BEGIN
               PERFORM set_config('synchronous_commit', 'off', true);
               INSERT INTO public.test_seq_calls DEFAULT VALUES RETURNING id INTO v_call;
               IF v_call = 1 THEN
                 INSERT INTO public.sequencer_pending_flush (dataset_id, lo_seq, hi_seq)
                 VALUES (p_ds, 1, 1);
                 stamped := 1;
                 lease := 'leading';
               ELSE
                 stamped := 0;
                 lease := 'deferred';
               END IF;
             END $$;",
        )
        .execute(&pool)
        .await
        .unwrap();
        let seq = Sequencer::new(pool.clone(), &WriteLimits::DEFAULT);
        let ok = tokio::time::timeout(Duration::from_secs(5), seq.drain(12, &Wake::default()))
            .await
            .expect("drain must terminate after flushing deferred stamps");
        assert!(ok);
        let remaining: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM public.sequencer_pending_flush WHERE dataset_id = 12",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(
            remaining, 0,
            "drain returned on Lease::Deferred without flushing unflushed stamps"
        );
    }

    /// When the very first cycle defers (`unflushed == false`), `drain` returns
    /// immediately without forcing a WAL flush on another leader's guard row.
    #[sqlx::test]
    async fn drain_skips_flush_on_deferred_when_nothing_unflushed(pool: PgPool) {
        sqlx::raw_sql(
            "ALTER FUNCTION liberty_write.sequence_led(int, int, uuid, double precision, boolean)
                 RENAME TO sequence_led_real;
             CREATE FUNCTION liberty_write.sequence_led(
                 p_ds int, p_batch int, p_node uuid, p_lease double precision, p_force boolean,
                 OUT stamped bigint, OUT lease text
             ) LANGUAGE plpgsql VOLATILE AS $$
             BEGIN
               stamped := 0;
               lease := 'deferred';
             END $$;",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO public.sequencer_pending_flush (dataset_id, lo_seq, hi_seq)
             VALUES (13, 1, 1)",
        )
        .execute(&pool)
        .await
        .unwrap();
        let seq = Sequencer::new(pool.clone(), &WriteLimits::DEFAULT);
        let ok = tokio::time::timeout(Duration::from_secs(5), seq.drain(13, &Wake::default()))
            .await
            .expect("drain must return immediately when deferred with nothing unflushed");
        assert!(ok);
        let untouched: Option<bool> = sqlx::query_scalar(
            "SELECT commit_lsn IS NULL FROM public.sequencer_pending_flush
             WHERE dataset_id = 13 AND hi_seq = 1",
        )
        .fetch_optional(&pool)
        .await
        .unwrap();
        assert_eq!(untouched, Some(true));
    }
}
