//! `/data/mutate` over a real database: what Studio and `@sanity/client`
//! send, and the answers they read (W6a brief §5.1).

use http::StatusCode;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::{CLIENT_QUERY, doc, mutate};
use crate::data::lake::{ADMIN, GLOBAL_HOST, HOST, server, store};

#[sqlx::test]
async fn create_returns_document_with_system_fields(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = server(store(pool, &connect, &[]).await).await;
    let body = json!({"mutations": [{"create": {"_id": "a", "_type": "post", "title": "A"}}],
                      "transactionId": "t1"});
    let (status, answer) = mutate(&server, CLIENT_QUERY, &body).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["transactionId"], "t1");
    let result = &answer["results"][0];
    assert_eq!(
        (&result["id"], &result["operation"]),
        (&json!("a"), &json!("create"))
    );
    let document = &result["document"];
    assert_eq!(document["_rev"], "t1");
    assert!(document["_createdAt"].is_string() && document["_updatedAt"].is_string());
    assert_eq!(
        doc(&server, "a").await["title"],
        "A",
        "queryable when answered"
    );
}

/// Studio's module-load teardown: `delete({query, params: {ids: []}})`.
#[sqlx::test]
async fn delete_by_query_teardown_shape(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(
        store(
            pool,
            &connect,
            &[
                r#"{"_id":"x","_type":"t"}"#,
                r#"{"_id":"drafts.x","_type":"t"}"#,
            ],
        )
        .await,
    )
    .await;
    let teardown = |ids: Value| {
        json!({"mutations": [{"delete": {
        "query": "*[_id in $ids]", "params": {"ids": ids}}}]})
    };
    let (status, answer) = mutate(&server, CLIENT_QUERY, &teardown(json!([]))).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["results"], json!([]));
    assert!(answer["transactionId"].is_string());
    let (status, answer) = mutate(&server, CLIENT_QUERY, &teardown(json!(["x", "drafts.x"]))).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["results"].as_array().unwrap().len(), 2);
    assert_eq!(doc(&server, "x").await, Value::Null);
}

#[sqlx::test]
async fn return_flags_shape_the_results(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, &[]).await).await;
    let create =
        |id: &str| json!({"mutations": [{"createIfNotExists": {"_id": id, "_type": "t"}}]});
    let (_, bare) = mutate(&server, "", &create("a")).await;
    assert_eq!(bare["results"], json!([{"operation": "create"}]));
    let (_, ids) = mutate(&server, "returnIds=true", &create("a")).await;
    // OQ-1 (oracle `mutate-results-and-options`): a kept document is "update".
    assert_eq!(ids["results"], json!([{"id": "a", "operation": "update"}]));
    let (_, docs) = mutate(&server, "returnDocuments=true", &create("b")).await;
    assert_eq!(docs["results"][0]["document"]["_id"], "b");
    assert!(docs["results"][0].get("id").is_none());
}

#[sqlx::test]
async fn dry_run_in_query_or_body_writes_nothing(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, &[]).await).await;
    let create = json!({"mutations": [{"create": {"_id": "a", "_type": "t"}}]});
    let (status, answer) = mutate(&server, "dryRun=true&returnIds=true", &create).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["results"][0]["operation"], "create");
    let in_body = json!({"mutations": create["mutations"], "dryRun": true});
    assert_eq!(mutate(&server, "", &in_body).await.0, StatusCode::OK);
    assert_eq!(doc(&server, "a").await, Value::Null);
}

#[sqlx::test]
async fn conflicts_are_409_with_their_type_and_index(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = server(store(pool, &connect, &[r#"{"_id":"a","_type":"t"}"#]).await).await;
    let exists = json!({"mutations": [{"create": {"_id": "b", "_type": "t"}},
                                      {"create": {"_id": "a", "_type": "t"}}]});
    let (status, answer) = mutate(&server, "", &exists).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(answer["error"]["type"], "mutationError");
    let item = &answer["error"]["items"][0];
    assert_eq!(item["error"]["type"], "documentAlreadyExistsError");
    assert_eq!(item["index"], 1);
    let stale =
        json!({"mutations": [{"patch": {"id": "a", "ifRevisionID": "nope", "set": {"x": 1}}}]});
    let (status, answer) = mutate(&server, "", &stale).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        answer["error"]["items"][0]["error"]["type"],
        "documentRevisionIDDoesNotMatchError"
    );
    let once =
        json!({"mutations": [{"create": {"_id": "c", "_type": "t"}}], "transactionId": "t9"});
    assert_eq!(mutate(&server, "", &once).await.0, StatusCode::OK);
    let (status, answer) = mutate(&server, "", &once).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        answer,
        json!({"error": {"type": "transactionAlreadyExistsError",
            "description": "A transaction with the ID \"t9\" already exists", "id": "t9"}})
    );
}

#[sqlx::test]
async fn invalid_mutations_are_400_mutation_error_with_their_index(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = server(store(pool, &connect, &[]).await).await;
    for (mutations, index) in [
        (
            json!([{"create": {"_id": "a", "_type": "t"}}, {"frobnicate": {}}]),
            1,
        ),
        (json!([{"create": {"_id": "a"}}]), 0),
    ] {
        let (status, answer) = mutate(&server, "", &json!({"mutations": mutations})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
        assert_eq!(answer["error"]["type"], "mutationError", "{answer}");
        assert_eq!(answer["error"]["items"][0]["index"], index, "{answer}");
    }
    assert_eq!(doc(&server, "a").await, Value::Null);
}

#[sqlx::test]
async fn malformed_bodies_and_selections_are_400(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, &[]).await).await;
    let path = "/v2025-02-19/data/mutate/d1";
    let not_json = server.send("POST", HOST, path, &[ADMIN], "{").await;
    assert_eq!(not_json.json()["error"]["type"], "httpInvalidRequestBody");
    let no_list = server
        .send("POST", HOST, path, &[ADMIN], r#"{"mutations":{}}"#)
        .await;
    assert_eq!(no_list.json()["error"]["type"], "httpBadRequest");
    let parse = json!({"mutations": [{"delete": {"query": "*[_id ==]"}}]});
    let (status, answer) = mutate(&server, "", &parse).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(answer["error"]["type"], "queryParseError", "{answer}");
    let both = json!({"mutations": [], "transactionId": "a"});
    assert_eq!(
        mutate(&server, "transactionId=b", &both).await.0,
        StatusCode::BAD_REQUEST
    );
}

#[sqlx::test]
async fn anonymous_mutate_is_401(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, &[]).await).await;
    let body = json!({"mutations": [{"create": {"_id": "a", "_type": "t"}}]}).to_string();
    let response = server
        .send("POST", HOST, "/v2025-02-19/data/mutate/d1", &[], &body)
        .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);
}

#[sqlx::test]
async fn unknown_dataset_is_404_and_project_path_is_the_same_endpoint(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = server(store(pool, &connect, &[]).await).await;
    let body = json!({"mutations": [{"create": {"_id": "a", "_type": "t"}}]}).to_string();
    let missing = server
        .send(
            "POST",
            HOST,
            "/v2025-02-19/data/mutate/nope",
            &[ADMIN],
            &body,
        )
        .await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);
    let by_path = server
        .send(
            "POST",
            GLOBAL_HOST,
            "/v2025-02-19/projects/p1/datasets/d1/mutate?returnIds=true",
            &[ADMIN],
            &body,
        )
        .await;
    assert_eq!(by_path.status, StatusCode::OK, "{:?}", by_path.body);
    assert_eq!(by_path.json()["results"][0]["id"], "a");
}
