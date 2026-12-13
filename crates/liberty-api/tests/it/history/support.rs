//! What the history tests share: a lake written through `/data/mutate`,
//! requests and NDJSON helpers.

use std::time::{Duration, Instant};

use http::StatusCode;
use liberty_testkit::TestServer;
use serde_json::{Value, json};
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::data::lake::{ADMIN, HOST, server, store};

/// create `drafts.a` (tx1), edit it (tx2), publish it (tx3), then create
/// `b` (tx4).
pub(crate) const LIFE: &[(&str, &str)] = &[
    (
        "tx1",
        r#"[{"create":{"_id":"drafts.a","_type":"t","n":1}}]"#,
    ),
    ("tx2", r#"[{"patch":{"id":"drafts.a","set":{"n":2}}}]"#),
    (
        "tx3",
        r#"[{"delete":{"id":"drafts.a"}},{"createOrReplace":{"_id":"a","_type":"t","n":2}}]"#,
    ),
    ("tx4", r#"[{"create":{"_id":"b","_type":"t"}}]"#),
];

/// A server whose log holds `txns`, all sequenced, and a plain pool on
/// its database.
pub(crate) async fn lake(
    pool: PgPoolOptions,
    connect: &PgConnectOptions,
    txns: &[(&str, &str)],
) -> (TestServer, PgPool) {
    let server = server(store(pool, connect, &[]).await).await;
    let db = write_log(&server, connect, txns).await;
    (server, db)
}

/// Writes `txns` through `server`'s `/data/mutate` and waits until they
/// are sequenced; a plain pool on the database.
pub(crate) async fn write_log(
    server: &TestServer,
    connect: &PgConnectOptions,
    txns: &[(&str, &str)],
) -> PgPool {
    for (txn, mutations) in txns {
        let body = format!(r#"{{"mutations":{mutations},"transactionId":"{txn}"}}"#);
        let path = "/v2025-02-19/data/mutate/d1?returnIds=true&visibility=sync";
        let response = server.send("POST", HOST, path, &[ADMIN], &body).await;
        assert_eq!(
            response.status,
            StatusCode::OK,
            "{txn}: {:?}",
            response.body
        );
    }
    let db = PgPoolOptions::new()
        .max_connections(2)
        .connect_lazy_with(connect.clone());
    wait_sequenced(&db).await;
    db
}

/// Waits until nothing is pending (history lists the sequenced log only).
pub(crate) async fn wait_sequenced(db: &PgPool) {
    let start = Instant::now();
    loop {
        let pending: i64 = sqlx::query_scalar(
            "SELECT (SELECT count(*) FROM txn_pending)
                  + (SELECT count(*) FROM sequencer_pending_flush)",
        )
        .fetch_one(db)
        .await
        .unwrap();
        if pending == 0 {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "{pending} pending"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// `GET path` as the administrator (or anonymously).
pub(crate) async fn get(server: &TestServer, path: &str, admin: bool) -> (StatusCode, String) {
    let headers: &[(&str, &str)] = if admin { &[ADMIN] } else { &[] };
    let response = server.request("GET", HOST, path, headers).await;
    let body = String::from_utf8(response.body.to_vec()).unwrap();
    (response.status, body)
}

/// Each NDJSON line, parsed.
pub(crate) fn lines(body: &str) -> Vec<Value> {
    body.lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// `value` with every `timestamp` replaced (they differ per run).
pub(crate) fn stable(mut value: Value) -> Value {
    match &mut value {
        Value::Object(map) => {
            for (key, item) in map.iter_mut() {
                *item = if key == "timestamp" {
                    json!("<timestamp>")
                } else {
                    stable(item.take())
                };
            }
        }
        Value::Array(items) => {
            for item in items.iter_mut() {
                *item = stable(item.take());
            }
        }
        _ => {}
    }
    value
}
