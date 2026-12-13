//! M5-H3 retention HTTP tests: `createSquashed` NDJSON streaming and
//! beyond-retention absence over `/data/history/{ds}/{transactions,documents}`.

use std::time::Duration;

use http::StatusCode;
use liberty_core::{HistoryLimits, Timestamp};
use liberty_store::run_history_maintenance_once;
use liberty_testkit::TestServer;
use serde_json::{Value, json};
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::m5::{commit_muts, ok_json, open_ds, wait_sequenced};
use super::support::{get, lines};
use crate::data::lake::{ADMIN, HOST, server};

const DOCUMENTS: &str = "/v2025-02-19/data/history/d1/documents";
const TXNS: &str = "/v2025-02-19/data/history/d1/transactions";

fn doc_summary(body: &Value) -> Value {
    body["documents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|doc| json!({"_id": doc["_id"], "_rev": doc["_rev"], "n": doc["n"]}))
        .collect()
}

async fn txn_iso(db: &PgPool, ds_id: i32, txn: &str) -> String {
    let ts: time::OffsetDateTime = sqlx::query_scalar(
        "SELECT committed_at FROM public.txn_index WHERE dataset_id = $1 AND txn_id = $2",
    )
    .bind(ds_id)
    .bind(txn)
    .fetch_one(db)
    .await
    .unwrap();
    Timestamp::try_from(ts).unwrap().event_text()
}

async fn seed_retention_http(
    pool: PgPoolOptions,
    connect: &PgConnectOptions,
) -> (TestServer, PgPool, String, String) {
    let (st, ds, db) = open_ds(pool, connect).await;
    for (txn, who, raw) in [
        (
            "t1",
            "u1",
            r#"[{"create":{"_id":"a","_type":"t","n":1}},{"create":{"_id":"b","_type":"t","n":10}},{"create":{"_id":"c","_type":"t","n":100}}]"#,
        ),
        ("t2", "u2", r#"[{"patch":{"id":"a","set":{"n":2}}}]"#),
        (
            "t3",
            "u1",
            r#"[{"patch":{"id":"a","set":{"n":3}}},{"delete":{"id":"c"}}]"#,
        ),
    ] {
        commit_muts(&st, &ds, txn, who, raw).await;
    }
    wait_sequenced(&db).await;
    for sql in [
        "UPDATE public.txn_index SET committed_at = committed_at - interval '10 days' WHERE dataset_id = $1",
        "UPDATE public.txn_log SET committed_at = committed_at - interval '10 days' WHERE dataset_id = $1",
        "UPDATE public.txn_docs SET committed_at = committed_at - interval '10 days' WHERE dataset_id = $1",
    ] {
        sqlx::query(sql).bind(ds.id).execute(&db).await.unwrap();
    }
    commit_muts(
        &st,
        &ds,
        "t4",
        "u3",
        r#"[{"patch":{"id":"a","set":{"n":4}}}]"#,
    )
    .await;
    wait_sequenced(&db).await;
    let t1_time = txn_iso(&db, ds.id, "t1").await;
    let t4_time = txn_iso(&db, ds.id, "t4").await;
    sqlx::query(
        "INSERT INTO public.dataset_history (dataset_id, retention) VALUES ($1, interval '5 days')",
    )
    .bind(ds.id)
    .execute(&db)
    .await
    .unwrap();
    let limits = HistoryLimits {
        maintenance_period: Duration::from_secs(60),
        snapshot_every: None,
        ..HistoryLimits::DEFAULT
    };
    while run_history_maintenance_once(&st, limits)
        .await
        .unwrap()
        .has_more
    {}
    (server(st).await, db, t1_time, t4_time)
}

/// Retention pruning squashes older transactions into `createSquashed` entries
/// that stream cleanly as NDJSON over `/data/history/{ds}/transactions/{id}`.
#[sqlx::test]
async fn transactions_stream_create_squashed_beyond_retention(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let (server, _db, _, _) = seed_retention_http(pool, &connect).await;
    let path = format!(
        "{TXNS}/a?excludeContent=true&includeIdentifiedDocumentsOnly=true&effectFormat=mendoza"
    );
    let response = server.request("GET", HOST, &path, &[ADMIN]).await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.headers["content-type"], "application/x-ndjson");
    let body = String::from_utf8(response.body.to_vec()).unwrap();
    let entries = lines(&body);
    assert_eq!(entries.len(), 2, "squashed boundary + recent t4: {body}");
    let squashed = &entries[0];
    assert_eq!(squashed["documentIDs"], json!(["a"]));
    assert!(squashed["effects"]["a"]["apply"].is_array());
    let cs = &squashed["mutations"][0]["createSquashed"];
    assert_eq!(cs["createdBy"], "u1");
    assert_eq!(cs["authors"], json!(["u1", "u2"]));
    assert_eq!(cs["document"]["_id"], "a");
    assert_eq!(cs["document"]["n"], 3);
    assert_eq!(entries[1]["id"], "t4");
    let (_, deleted_body) = get(&server, &format!("{TXNS}/c?excludeContent=true"), true).await;
    assert!(
        deleted_body.trim().is_empty(),
        "pruned delete: {deleted_body}"
    );
}

/// Revisions and timestamps before the retention cutoff are absent over HTTP
/// (`{"documents": []}`), never a wrong body or 500.
#[sqlx::test]
async fn revision_beyond_retention_is_absent_over_http(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let (server, _db, t1_time, t4_time) = seed_retention_http(pool, &connect).await;
    for pruned in ["t1", "t2", "t3"] {
        let res = ok_json(&server, &format!("{DOCUMENTS}/a,b,c?revision={pruned}")).await;
        assert_eq!(res, json!({"documents": []}), "pruned rev {pruned}");
    }
    let old_time = ok_json(&server, &format!("{DOCUMENTS}/a,b?time={t1_time}")).await;
    assert_eq!(old_time, json!({"documents": []}));
    let pruned_del = ok_json(&server, &format!("{DOCUMENTS}/c?lastRevision=true")).await;
    assert_eq!(pruned_del, json!({"documents": []}));
    let recent = ok_json(&server, &format!("{DOCUMENTS}/a,b?time={t4_time}")).await;
    assert_eq!(
        doc_summary(&recent),
        json!([
            {"_id": "a", "_rev": "t4", "n": 4},
            {"_id": "b", "_rev": "t1", "n": 10},
        ])
    );
}
