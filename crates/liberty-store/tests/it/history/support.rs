//! What the history tests share: a lake with a sequenced log, and reads.

use liberty_core::{DocumentId, Timestamp};
use liberty_store::{Author, CommitMode, ReadAccess, Seq, TransactionsRequest};
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use time::OffsetDateTime;

use crate::commit::fixture::{Lake, request};

/// A lake with a sequenced log of `txns`: `(txn, author, mutations)`.
pub(crate) async fn lake(
    pool: PgPoolOptions,
    connect: &PgConnectOptions,
    txns: &[(&str, &str, &str)],
) -> Lake {
    let lake = Lake::new(pool, connect).await;
    for &(txn, author, mutations) in txns {
        let mut commit = request(txn, mutations, CommitMode::Commit);
        commit.author = Author::new(author);
        lake.store.commit(&lake.ds, commit).await.unwrap();
    }
    lake.sequenced().await;
    lake
}

/// A transactions read of every transaction, oldest first.
pub(crate) fn all() -> TransactionsRequest {
    TransactionsRequest {
        ids: None,
        identified_only: false,
        authors: None,
        from: None,
        to: None,
        from_time: None,
        to_time: None,
        reverse: false,
        limit: None,
        mutations: false,
    }
}

pub(crate) fn ids(texts: &[&str]) -> Vec<DocumentId> {
    texts.iter().map(|id| id.parse().unwrap()).collect()
}

/// The log position of `txn`.
pub(crate) async fn seq(lake: &Lake, txn: &str) -> Seq {
    let txn = txn.parse().unwrap();
    lake.store.seq_of(&lake.ds, &txn).await.unwrap().unwrap()
}

/// What a read lists: each transaction's id and its listed documents.
pub(crate) async fn listed(
    lake: &Lake,
    access: ReadAccess,
    request: TransactionsRequest,
) -> Vec<(String, Vec<String>)> {
    use futures_util::TryStreamExt;
    let listed: Vec<_> = lake
        .store
        .history_transactions(&lake.ds, access, request)
        .into_stream()
        .try_collect()
        .await
        .unwrap();
    listed
        .into_iter()
        .map(|txn| {
            let docs = txn.documents.iter().map(|d| d.id.to_string()).collect();
            (txn.txn.to_string(), docs)
        })
        .collect()
}

/// Seeds `count` sequenced writes alternating between `hot` and `drafts.hot`.
pub(crate) async fn seed_hot_family(pool: &PgPool, ds_id: i32, count: usize) -> Timestamp {
    let base_time = OffsetDateTime::UNIX_EPOCH + time::Duration::days(20_000);
    let (mut seqs, mut txns, mut times, mut docs, mut prevs, mut effects) = (
        Vec::with_capacity(count),
        Vec::with_capacity(count),
        Vec::with_capacity(count),
        Vec::with_capacity(count),
        Vec::with_capacity(count),
        Vec::with_capacity(count),
    );
    let (mut last_pub, mut last_draft) = (String::new(), String::new());
    for step in 1..=count {
        let txn = format!("t{step:05}");
        let is_draft = step % 2 == 0;
        let doc = if is_draft { "drafts.hot" } else { "hot" };
        let prev = if is_draft {
            &mut last_draft
        } else {
            &mut last_pub
        };
        let eff = if prev.is_empty() {
            format!(
                r#"{{"{doc}":{{"apply":[0,{{"_id":"{doc}","_type":"post"}}],"revert":[0,null]}}}}"#
            )
        } else {
            format!(r#"{{"{doc}":{{"apply":[19,0],"revert":[19,0]}}}}"#)
        };
        prevs.push(prev.clone());
        prev.clone_from(&txn);
        seqs.push(i64::try_from(step).unwrap());
        txns.push(txn);
        times.push(base_time + time::Duration::seconds(i64::try_from(step).unwrap()));
        docs.push(doc.to_owned());
        effects.push(eff);
    }
    sqlx::query(
        "INSERT INTO public.txn_index (dataset_id, txn_id, committed_at, hint_lsn, doc_ids, prev_revs)
         SELECT $1, t, ts, '0/1'::pg_lsn, ARRAY[d], ARRAY[p]
           FROM unnest($2::text[], $3::timestamptz[], $4::text[], $5::text[]) AS u(t, ts, d, p)",
    )
    .bind(ds_id).bind(&txns).bind(&times).bind(&docs).bind(&prevs)
    .execute(pool).await.unwrap();
    sqlx::query(
        "INSERT INTO public.txn_log (dataset_id, txn_id, committed_at, author, mutations, effects)
         SELECT $1, t, ts, 'u1', '[]', e
           FROM unnest($2::text[], $3::timestamptz[], $4::text[]) AS u(t, ts, e)",
    )
    .bind(ds_id)
    .bind(&txns)
    .bind(&times)
    .bind(&effects)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.txn_seq (dataset_id, seq, txn_id)
         SELECT $1, s, t FROM unnest($2::bigint[], $3::text[]) AS u(s, t)",
    )
    .bind(ds_id)
    .bind(&seqs)
    .bind(&txns)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query("ANALYZE public.txn_docs, public.txn_index, public.txn_log")
        .execute(pool)
        .await
        .unwrap();
    Timestamp::try_from(base_time).unwrap()
}
