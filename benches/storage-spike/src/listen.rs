//! L1: the listen tailer of spec §7.1 — `NOTIFY` (no payload) is only a wake-up; the tailer
//! then reads `transactions WHERE seq > last` and "delivers" every row it gets.
//!
//! Client-side numbers are bounds: "after ack" is a lower bound (the commit became visible
//! before the writer saw its ack), "after send" an upper bound. With
//! `track_commit_timestamp = on` the server-side commit timestamp gives the direct value.

use std::collections::HashMap;
use std::time::Instant;

use anyhow::Result;
use hdrhistogram::Histogram;
use sqlx::PgPool;
use sqlx::postgres::PgListener;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::generate::{DATASET, PROJECT};
use crate::mutations::{CHANNEL, Commit};
use crate::stats::{histogram, record};

const TAIL: &str = "SELECT seq, mutations::text, effects::text, NULL::int8 FROM transactions
 WHERE project = $1 AND dataset = $2 AND seq > $3 ORDER BY seq";

/// With `track_commit_timestamp = on`: also the server-side commit → read delay in µs, which
/// removes client clock/scheduling and port-forward effects from the measurement.
const TAIL_TS: &str = "SELECT seq, mutations::text, effects::text,
   (extract(epoch FROM clock_timestamp() - pg_xact_commit_timestamp(xmin)) * 1000000)::int8
 FROM transactions WHERE project = $1 AND dataset = $2 AND seq > $3 ORDER BY seq";

/// Per delivered `seq`: when the tailer had the row in hand, and the server-side delay (µs).
pub(crate) type Deliveries = HashMap<i64, (Instant, Option<i64>)>;

/// Starts the tailer; it stops (and returns its deliveries) once `stop` flips to `true`
/// and it has caught up with `dataset_seq`.
pub(crate) async fn spawn_tailer(
    pool: &PgPool,
    mut stop: watch::Receiver<bool>,
) -> Result<JoinHandle<Result<Deliveries>>> {
    let mut listener = PgListener::connect_with(pool).await?;
    listener.listen(CHANNEL).await?;
    let mut conn = pool.acquire().await?;
    let mut last: i64 =
        sqlx::query_scalar("SELECT seq FROM dataset_seq WHERE project = $1 AND dataset = $2")
            .bind(PROJECT)
            .bind(DATASET)
            .fetch_one(&mut *conn)
            .await?;
    let ts: String = sqlx::query_scalar("SHOW track_commit_timestamp")
        .fetch_one(&mut *conn)
        .await?;
    let tail = if ts == "on" { TAIL_TS } else { TAIL };
    Ok(tokio::spawn(async move {
        let mut out = Deliveries::new();
        loop {
            let stopping = tokio::select! {
                n = listener.recv() => { n?; false }
                _ = stop.changed() => true,
            };
            let rows: Vec<(i64, String, String, Option<i64>)> = sqlx::query_as(tail)
                .bind(PROJECT)
                .bind(DATASET)
                .bind(last)
                .fetch_all(&mut *conn)
                .await?;
            let now = Instant::now();
            for (seq, _mutations, _effects, server_us) in rows {
                out.insert(seq, (now, server_us));
                last = last.max(seq);
            }
            if stopping {
                return Ok(out);
            }
        }
    }))
}

/// Delivery latency after commit ack, and after commit statement send (upper bound).
pub(crate) struct ListenResult {
    pub(crate) after_ack: Histogram<u64>,
    pub(crate) after_send: Histogram<u64>,
    /// Server-side commit timestamp → tailer read (empty without `track_commit_timestamp`).
    pub(crate) server: Histogram<u64>,
    pub(crate) missing: usize,
}

pub(crate) fn join(commits: &[Commit], delivered: &Deliveries) -> Result<ListenResult> {
    let mut r = ListenResult {
        after_ack: histogram()?,
        after_send: histogram()?,
        server: histogram()?,
        missing: 0,
    };
    for c in commits {
        match delivered.get(&c.seq) {
            Some((t, server_us)) => {
                record(&mut r.after_ack, t.saturating_duration_since(c.acked));
                record(&mut r.after_send, t.saturating_duration_since(c.sent));
                if let Some(us) = server_us {
                    record(
                        &mut r.server,
                        std::time::Duration::from_micros(u64::try_from(*us).unwrap_or(0)),
                    );
                }
            }
            None => r.missing += 1,
        }
    }
    Ok(r)
}
