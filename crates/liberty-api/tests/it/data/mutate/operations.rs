//! Each mutation kind's answer, the URL parameters `@sanity/client` and
//! Studio send, the body limit and what an API version allows (review
//! A8, A10).

use http::StatusCode;
use liberty_core::{KeyColumnBounds, RequestLimits};
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::{CLIENT_QUERY, doc, mutate, mutate_at};
use crate::data::lake::{server, server_with, store};

fn body(txn: &str, mutations: &Value) -> Value {
    json!({"mutations": mutations, "transactionId": txn})
}

/// `operation` of each result of a commit `mutations` makes.
async fn operations(server: &liberty_testkit::TestServer, txn: &str, mutations: Value) -> Value {
    let (status, answer) = mutate(server, CLIENT_QUERY, &body(txn, &mutations)).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    answer["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|result| result["operation"].clone())
        .collect()
}

#[sqlx::test]
async fn update_delete_and_create_or_replace_answer_their_operation(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = server(store(pool, &connect, &[]).await).await;
    let created = json!([{"create": {"_id": "a", "_type": "t", "n": 1}}]);
    assert_eq!(operations(&server, "t1", created).await, json!(["create"]));
    let replaced = json!([{"createOrReplace": {"_id": "a", "_type": "t", "n": 2}},
                          {"createOrReplace": {"_id": "b", "_type": "t"}}]);
    assert_eq!(
        operations(&server, "t2", replaced).await,
        json!(["update", "create"])
    );
    let patched = json!([{"patch": {"id": "a", "inc": {"n": 1}}}]);
    assert_eq!(operations(&server, "t3", patched).await, json!(["update"]));
    assert_eq!(doc(&server, "a").await["n"], 3);
    let deleted = json!([{"delete": {"id": "a"}}]);
    assert_eq!(operations(&server, "t4", deleted).await, json!(["delete"]));
    assert_eq!(doc(&server, "a").await, Value::Null);
}

#[sqlx::test]
async fn auto_generate_array_keys_keys_only_keyless_objects(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = server(store(pool, &connect, &[]).await).await;
    let items = json!([{"x": 1}, {"_key": "k", "x": 2}]);
    let create = |id: &str| json!([{"create": {"_id": id, "_type": "t", "items": items}}]);
    let query = format!("{CLIENT_QUERY}&autoGenerateArrayKeys=true");
    let (status, _) = mutate(&server, &query, &body("t1", &create("a"))).await;
    assert_eq!(status, StatusCode::OK);
    let keyed = doc(&server, "a").await["items"].clone();
    let generated = keyed[0]["_key"].as_str().unwrap();
    assert!(
        generated.len() == 12 && generated.chars().all(|c| c.is_ascii_hexdigit()),
        "{keyed}"
    );
    assert_eq!(keyed[1]["_key"], "k");
    let (status, _) = mutate(&server, CLIENT_QUERY, &body("t2", &create("b"))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        doc(&server, "b").await["items"],
        items,
        "as sent without it"
    );
}

/// The client's spelling (the one Studio sends); Liberty validates no
/// cross-dataset reference, so it changes nothing. The docs' spelling is
/// refused: `hosted::unknown_query_parameters_are_400`.
#[sqlx::test]
async fn skip_cross_dataset_reference_validation_is_accepted(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = server(store(pool, &connect, &[]).await).await;
    let query = format!("{CLIENT_QUERY}&skipCrossDatasetReferenceValidation=true");
    let create = json!([{"create": {"_id": "a", "_type": "t"}}]);
    let (status, answer) = mutate(&server, &query, &body("t1", &create)).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
}

#[sqlx::test]
/// Past `mutate_body_bytes` the body is cut off unread: 400
/// `httpInvalidRequestBody` with `bodyTruncated`, as every endpoint
/// answers a body past its limit.
async fn a_body_over_the_mutate_limit_is_refused_truncated(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let limits = RequestLimits {
        mutate_body_bytes: 1024,
        ..RequestLimits::DEFAULT
    };
    let store = store(pool, &connect, &[]).await;
    let server = server_with(store, |state| state.request_limits(limits)).await;
    let large = json!([{"create": {"_id": "a", "_type": "t", "s": "x".repeat(2048)}}]);
    let (status, answer) = mutate(&server, CLIENT_QUERY, &body("t1", &large)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        (&answer["error"]["type"], &answer["error"]["bodyTruncated"]),
        (&json!("httpInvalidRequestBody"), &json!(true)),
        "{answer}"
    );
    assert_eq!(doc(&server, "a").await, Value::Null);
}

/// A8: `versions.<release>.<id>` ids exist from API v2025-02-19
/// (`Policy::ReleaseVersions`); before it a mutation naming one is the
/// client's 400, as given, as a prefix or as a target.
#[sqlx::test]
async fn release_version_ids_are_refused_before_2025_02_19(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = server(store(pool, &connect, &[]).await).await;
    for (txn, mutations) in [
        (
            "t1",
            json!([{"create": {"_id": "versions.rA.a", "_type": "t"}}]),
        ),
        (
            "t2",
            json!([{"create": {"_id": "versions.rA.", "_type": "t"}}]),
        ),
        ("t3", json!([{"delete": {"id": "versions.rA.a"}}])),
    ] {
        let (status, answer) = mutate_at(&server, "2024-06-01", "", &body(txn, &mutations)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{txn}: {answer}");
        assert_eq!(answer["error"]["type"], "mutationError", "{txn}");
    }
    let drafts = json!([{"create": {"_id": "drafts.a", "_type": "t"}}]);
    let (status, _) = mutate_at(&server, "2024-06-01", "", &body("t4", &drafts)).await;
    assert_eq!(status, StatusCode::OK, "other ids are unchanged");
    let version = json!([{"create": {"_id": "versions.rA.a", "_type": "t"}}]);
    let (status, _) = mutate_at(&server, "2025-02-19", "", &body("t5", &version)).await;
    assert_eq!(status, StatusCode::OK);
}

/// A `_type` or `transactionId` longer than its B-tree key column holds
/// is the client's 400 `mutationError` before any SQL, never the
/// database's 500 (audit `store/unbounded-btree-key-columns`).
#[sqlx::test]
async fn overlong_type_and_transaction_id_are_400(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, &[]).await).await;
    let long_type = "t".repeat(KeyColumnBounds::MAX_TYPE_BYTES + 1);
    let long_txn = "x".repeat(KeyColumnBounds::MAX_TRANSACTION_ID_BYTES + 1);
    for (txn, kind) in [("t1", long_type.as_str()), (long_txn.as_str(), "t")] {
        let create = json!([{"create": {"_id": "a", "_type": kind}}]);
        let (status, answer) = mutate(&server, CLIENT_QUERY, &body(txn, &create)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
        assert_eq!(answer["error"]["type"], "mutationError", "{answer}");
        assert_eq!(doc(&server, "a").await, Value::Null);
    }
}
