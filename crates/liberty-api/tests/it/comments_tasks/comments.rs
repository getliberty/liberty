//! Comment document round trip in the `<ds>-comments` addon dataset: setup,
//! discovery, shared addon SSE listen, create, query, edit, and resolve.

use std::time::Duration;

use http::StatusCode;
use liberty_testkit::TestStream;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::data::lake::{ADMIN, HOST, server, store};

const LISTEN_WAIT: Duration = Duration::from_secs(5);

async fn next_event(stream: &mut TestStream) -> Option<(String, String, Value)> {
    tokio::time::timeout(LISTEN_WAIT, read_named(stream))
        .await
        .ok()
        .flatten()
}

async fn read_named(stream: &mut TestStream) -> Option<(String, String, Value)> {
    loop {
        let block = stream.next_event(LISTEN_WAIT).await?;
        let (mut name, mut id, mut data) = (String::new(), String::new(), json!(null));
        for line in block.lines() {
            if let Some(value) = line.strip_prefix("event: ") {
                value.clone_into(&mut name);
            } else if let Some(value) = line.strip_prefix("id: ") {
                value.clone_into(&mut id);
            } else if let Some(value) = line.strip_prefix("data: ") {
                data = serde_json::from_str(value).unwrap();
            }
        }
        if !name.is_empty() {
            return Some((name, id, data));
        }
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn comment_document_round_trip_in_addon_dataset(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let srv = server(store(pool, &connect, &[]).await).await;

    // 1. Setup `<ds>-comments` via `POST /v*/comments/<ds>/setup`.
    let setup = srv
        .send("POST", HOST, "/v2025-02-19/comments/d1/setup", &[ADMIN], "")
        .await;
    assert_eq!(setup.status, StatusCode::OK, "{:?}", setup.body);
    assert_eq!(
        setup.json(),
        json!({"datasetName": "d1-comments", "response": "ok"})
    );

    // 2. Discover it via `GET /projects/{id}/datasets?datasetProfile=comments&addonFor=<ds>`.
    let list = srv
        .request(
            "GET",
            HOST,
            "/v2025-02-19/projects/p1/datasets?datasetProfile=comments&addonFor=d1",
            &[ADMIN],
        )
        .await;
    assert_eq!(list.status, StatusCode::OK, "{:?}", list.body);
    let datasets = list.json();
    assert_eq!(datasets.as_array().map(Vec::len), Some(1), "{datasets}");
    assert_eq!(datasets[0]["name"], json!("d1-comments"));
    assert_eq!(datasets[0]["datasetProfile"], json!("comments"));
    assert_eq!(datasets[0]["addonFor"], json!(null));
    assert_eq!(datasets[0]["aclMode"], json!("private"));

    // 3. Open the shared addon listener Studio uses for comments and tasks.
    let listen_path = "/v2025-02-19/data/listen/d1-comments?\
        query=*%5B_type%20in%20%5B%22comment%22%2C%20%22tasks.task%22%5D%5D\
        &includeResult=true&includeAllVersions=true&visibility=query";
    let mut stream = srv.open_stream(HOST, listen_path, &[ADMIN]).await;
    let (welcome, _, _) = next_event(&mut stream).await.expect("welcome event");
    assert_eq!(welcome, "welcome");

    // 4. Create a comment document targeting `doc-alpha` in `d1-comments`.
    let create_body = json!({
        "transactionId": "tx-comment-create",
        "mutations": [{
            "create": {
                "_id": "comment-1",
                "_type": "comment",
                "authorId": "u-author",
                "threadId": "thread-1",
                "status": "open",
                "message": [{
                    "_type": "block",
                    "_key": "b1",
                    "children": [{"_type": "span", "_key": "s1", "text": "Initial note"}]
                }],
                "target": {
                    "documentType": "article",
                    "document": {
                        "_type": "crossDatasetReference",
                        "_ref": "doc-alpha",
                        "_dataset": "d1",
                        "_projectId": "p1",
                        "_weak": true
                    }
                }
            }
        }]
    });
    let created = srv
        .send(
            "POST",
            HOST,
            "/v2025-02-19/data/mutate/d1-comments?returnIds=true&returnDocuments=true",
            &[ADMIN],
            &create_body.to_string(),
        )
        .await;
    assert_eq!(created.status, StatusCode::OK, "{:?}", created.body);

    // Listener receives the appear event with full result document.
    let (ev_name, ev_id, ev_data) = next_event(&mut stream).await.expect("comment appear event");
    assert_eq!(ev_name, "mutation");
    assert_eq!(ev_id, "tx-comment-create#comment-1");
    assert_eq!(ev_data["transition"], json!("appear"));
    assert_eq!(ev_data["result"]["_id"], json!("comment-1"));
    assert_eq!(ev_data["result"]["status"], json!("open"));

    // 5. Query the comment via Studio's comments query.
    let query_path = "/v2025-02-19/data/query/d1-comments?\
        query=*%5B_type%20%3D%3D%20%22comment%22%20%26%26%20target.document._ref%20%3D%3D%20%24documentId%20%26%26%20!defined(target.documentVersionId)%5D%7B_id%2Cstatus%2CthreadId%2Cmessage%7D\
        &%24documentId=%22doc-alpha%22";
    let fetched = srv.request("GET", HOST, query_path, &[ADMIN]).await;
    assert_eq!(fetched.status, StatusCode::OK, "{:?}", fetched.body);
    let rows = fetched.json()["result"].clone();
    assert_eq!(rows.as_array().map(Vec::len), Some(1), "{rows}");
    assert_eq!(rows[0]["_id"], json!("comment-1"));
    assert_eq!(rows[0]["status"], json!("open"));

    // 6. Edit and resolve the comment document.
    let resolve_body = json!({
        "transactionId": "tx-comment-resolve",
        "mutations": [{
            "patch": {
                "id": "comment-1",
                "set": {
                    "status": "resolved",
                    "lastEditedAt": "2026-12-10T12:00:00Z"
                }
            }
        }]
    });
    let resolved = srv
        .send(
            "POST",
            HOST,
            "/v2025-02-19/data/mutate/d1-comments?returnDocuments=true",
            &[ADMIN],
            &resolve_body.to_string(),
        )
        .await;
    assert_eq!(resolved.status, StatusCode::OK, "{:?}", resolved.body);

    // Listener delivers the update with resolved status.
    let (ev_name, ev_id, ev_data) = next_event(&mut stream).await.expect("comment update event");
    assert_eq!(ev_name, "mutation");
    assert_eq!(ev_id, "tx-comment-resolve#comment-1");
    assert_eq!(ev_data["transition"], json!("update"));
    assert_eq!(ev_data["result"]["status"], json!("resolved"));

    // Query reflects resolved status.
    let after = srv.request("GET", HOST, query_path, &[ADMIN]).await;
    assert_eq!(after.status, StatusCode::OK, "{:?}", after.body);
    assert_eq!(after.json()["result"][0]["status"], json!("resolved"));
}
