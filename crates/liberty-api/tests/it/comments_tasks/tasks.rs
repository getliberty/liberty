//! Task document targeting a release version document (`versions.<rel>.<doc>`)
//! in `<ds>-comments`: create, version-scoped query, edit, and complete.

use http::StatusCode;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::data::lake::{ADMIN, HOST, server, store};

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn task_targeting_version_document(pool: PgPoolOptions, connect: PgConnectOptions) {
    let srv = server(store(pool, &connect, &[]).await).await;

    // 1. Setup the comments/tasks addon dataset.
    let setup = srv
        .send("POST", HOST, "/v2025-02-19/comments/d1/setup", &[ADMIN], "")
        .await;
    assert_eq!(setup.status, StatusCode::OK, "{:?}", setup.body);
    assert_eq!(
        setup.json(),
        json!({"datasetName": "d1-comments", "response": "ok"})
    );

    // 2. Create a release in `d1` and seed both a draft and a release version document.
    let create_release = json!({
        "actions": [{
            "actionType": "sanity.action.release.create",
            "releaseId": "rel-task-1",
            "metadata": {
                "title": "Launch Batch",
                "releaseType": "asap"
            }
        }]
    });
    let rel_res = srv
        .send(
            "POST",
            HOST,
            "/v2025-02-19/data/actions/d1",
            &[ADMIN],
            &create_release.to_string(),
        )
        .await;
    assert_eq!(rel_res.status, StatusCode::OK, "{:?}", rel_res.body);

    let seed_docs = json!({
        "mutations": [
            {"create": {"_id": "drafts.doc-alpha", "_type": "article", "title": "Draft Copy"}},
            {"create": {"_id": "versions.rel-task-1.doc-alpha", "_type": "article", "title": "Release Copy"}}
        ]
    });
    let seeded = srv
        .send(
            "POST",
            HOST,
            "/v2025-02-19/data/mutate/d1?visibility=sync",
            &[ADMIN],
            &seed_docs.to_string(),
        )
        .await;
    assert_eq!(seeded.status, StatusCode::OK, "{:?}", seeded.body);

    // 3. Create a task in `d1-comments` targeting `versions.rel-task-1.doc-alpha`.
    let create_task = json!({
        "mutations": [{
            "create": {
                "_id": "task-1",
                "_type": "tasks.task",
                "title": "Review release copy",
                "status": "open",
                "authorId": "u-author",
                "subscribers": ["u-author"],
                "target": {
                    "documentType": "article",
                    "documentVersionId": "rel-task-1",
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
            "/v2025-02-19/data/mutate/d1-comments?returnDocuments=true",
            &[ADMIN],
            &create_task.to_string(),
        )
        .await;
    assert_eq!(created.status, StatusCode::OK, "{:?}", created.body);

    // 4. Query tasks in `d1-comments` and verify version scoping.
    let list_q = "/v2025-02-19/data/query/d1-comments?\
        query=*%5B_type%20%3D%3D%20%22tasks.task%22%5D%20%7C%20order(_createdAt%20desc)";
    let listed = srv.request("GET", HOST, list_q, &[ADMIN]).await;
    assert_eq!(listed.status, StatusCode::OK, "{:?}", listed.body);
    let tasks = listed.json()["result"].clone();
    assert_eq!(tasks.as_array().map(Vec::len), Some(1), "{tasks}");
    assert_eq!(tasks[0]["_id"], json!("task-1"));
    assert_eq!(tasks[0]["status"], json!("open"));
    assert_eq!(tasks[0]["target"]["document"]["_ref"], json!("doc-alpha"));
    assert_eq!(tasks[0]["target"]["documentVersionId"], json!("rel-task-1"));

    // A draft-scoped filter (no `documentVersionId`) must NOT match the version-scoped task.
    let draft_only_q = "/v2025-02-19/data/query/d1-comments?\
        query=*%5B_type%20%3D%3D%20%22tasks.task%22%20%26%26%20!defined(target.documentVersionId)%5D";
    let draft_tasks = srv.request("GET", HOST, draft_only_q, &[ADMIN]).await;
    assert_eq!(draft_tasks.status, StatusCode::OK, "{:?}", draft_tasks.body);
    assert_eq!(draft_tasks.json()["result"], json!([]));

    // 5. Edit assignee/title and complete (`status: "closed"`) the task.
    let edit_and_complete = json!({
        "mutations": [{
            "patch": {
                "id": "task-1",
                "set": {
                    "title": "Review release copy (done)",
                    "assignedTo": "u-reviewer",
                    "status": "closed"
                }
            }
        }]
    });
    let patched = srv
        .send(
            "POST",
            HOST,
            "/v2025-02-19/data/mutate/d1-comments?returnDocuments=true",
            &[ADMIN],
            &edit_and_complete.to_string(),
        )
        .await;
    assert_eq!(patched.status, StatusCode::OK, "{:?}", patched.body);

    let after = srv.request("GET", HOST, list_q, &[ADMIN]).await;
    assert_eq!(after.status, StatusCode::OK, "{:?}", after.body);
    let updated = &after.json()["result"][0];
    assert_eq!(updated["title"], json!("Review release copy (done)"));
    assert_eq!(updated["assignedTo"], json!("u-reviewer"));
    assert_eq!(updated["status"], json!("closed"));
}
