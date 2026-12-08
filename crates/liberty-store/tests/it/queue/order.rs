//! The order of the log across slots and reclaims: concurrent sequencers
//! stamp a queue spread over every slot in hint order, once each, with
//! chains intact; a listener resumes across a reclaim without a gap.

use std::time::{Duration, Instant};

use liberty_store::Seq;
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::{drain, reclaim};
use crate::commit::fixture::Lake;
use crate::write::call::{Family, Write, commit_txn};
use crate::write::layout::dataset;

/// Ten documents written four times each, interleaved (so every chain
/// crosses slots), spread round-robin over the ring in hint order; two
/// sequencers drain it three rows at a time at once. Every transaction is
/// stamped exactly once, in hint order, with no gap.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn concurrent_sequencers_stamp_every_slot_in_hint_order(pool: PgPool) {
    let ds = dataset(&pool).await;
    let mut conn = pool.acquire().await.unwrap();
    for round in 0..4 {
        for doc in 0..10 {
            let (id, txn) = (format!("d{doc}"), format!("r{round}-d{doc}"));
            let expected = if round == 0 {
                String::new()
            } else {
                format!("r{}-d{doc}", round - 1)
            };
            let family = Family::default();
            let op = if round == 0 { "c" } else { "u" };
            let write = Write {
                op,
                id: &id,
                expected: &expected,
            };
            commit_txn(&mut conn, ds, &txn, &family, &[write])
                .await
                .unwrap();
        }
    }
    sqlx::query(
        "UPDATE public.txn_pending p
            SET slot = (o.n % liberty_write.pending_ring())::smallint
           FROM (SELECT txn_id, row_number() OVER (ORDER BY hint_lsn, txn_id) AS n
                   FROM public.txn_pending WHERE dataset_id = $1) o
          WHERE p.dataset_id = $1 AND p.txn_id = o.txn_id",
    )
    .bind(ds)
    .execute(&pool)
    .await
    .unwrap();
    let (mut a, mut b) = (pool.acquire().await.unwrap(), pool.acquire().await.unwrap());
    tokio::join!(drain(&mut a, ds, 3), drain(&mut b, ds, 3));
    let (stamped, by_hint, seqs): (Vec<String>, Vec<String>, Vec<i64>) = sqlx::query_as(
        "SELECT array_agg(s.txn_id ORDER BY s.seq),
                array_agg(s.txn_id ORDER BY i.hint_lsn, i.txn_id),
                array_agg(s.seq ORDER BY s.seq)
           FROM public.txn_seq s JOIN public.txn_index i USING (dataset_id, txn_id)
          WHERE s.dataset_id = $1",
    )
    .bind(ds)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(stamped, by_hint);
    assert_eq!(seqs, (1..=40).collect::<Vec<i64>>());
    let pending: i64 = sqlx::query_scalar("SELECT count(*) FROM public.txn_pending")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(pending, 0);
}

/// Reclaims until one empties a slot (the slot the first commits used
/// becomes reclaimable two periods later), at most 15 s.
async fn reclaim_a_slot(db: &PgPool) {
    let start = Instant::now();
    let mut conn = db.acquire().await.unwrap();
    loop {
        let done = reclaim(&mut conn).await;
        assert_eq!((done.busy, done.occupied), (0, 0), "{done:?}");
        if done.truncated > 0 {
            return;
        }
        assert!(start.elapsed() < Duration::from_secs(15), "no slot rotated");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn commit_creates(lake: &Lake, txns: &[&str]) {
    for txn in txns {
        let create = format!(r#"[{{"create":{{"_id":"{txn}","_type":"t"}}}}]"#);
        lake.commit(txn, &create).await.unwrap();
    }
    lake.sequenced().await;
}

/// A listener that read the log up to seq 3 resumes after the slot those
/// commits were queued in was truncated: the log (`txn_seq`, `txn_log`)
/// is untouched, so it reads 4..6 and the whole log reads 1..6.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_listener_resumes_across_a_reclaim(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = Lake::new(pool, &connect).await;
    commit_creates(&lake, &["t1", "t2", "t3"]).await;
    let first = lake
        .store
        .log_since(&lake.ds, Seq::ORIGIN, 100)
        .await
        .unwrap();
    let resume = first.last().unwrap().seq;
    assert_eq!(resume, Seq::from(3));
    reclaim_a_slot(&lake.db).await;
    commit_creates(&lake, &["t4", "t5", "t6"]).await;
    let txns = |entries: Vec<liberty_store::LogEntry>| {
        entries
            .into_iter()
            .map(|entry| (entry.seq, entry.txn.to_string()))
            .collect::<Vec<_>>()
    };
    let later = lake.store.log_since(&lake.ds, resume, 100).await.unwrap();
    let expected: Vec<(Seq, String)> = (4..=6).map(|n| (Seq::from(n), format!("t{n}"))).collect();
    assert_eq!(txns(later), expected);
    let all = lake
        .store
        .log_since(&lake.ds, Seq::ORIGIN, 100)
        .await
        .unwrap();
    assert_eq!(all.len(), 6);
}
