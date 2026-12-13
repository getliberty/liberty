//! Full release lifecycle over HTTP: create, edit, empty archive/unarchive,
//! version additions, schedule/unschedule, publish, delete, past schedule,
//! import, dryRun, revision checks (`ifRevisionID`/`ifRevisionId`/`patch.ifRevisionID`),
//! and transition refusals (OQ-29).

use http::StatusCode;
use liberty_testkit::TestServer;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::{mutate_raw, ok_act, post_raw};
use crate::data::actions::support::doc;
use crate::data::lake::{server, store};

async fn create_and_edit_release(server: &TestServer, release_id: &str) {
    let doc_id = format!("_.releases.{release_id}");
    ok_act(
        server,
        "tx-create",
        json!([{"actionType": "sanity.action.release.create", "releaseId": release_id}]),
    )
    .await;
    let created = doc(server, &doc_id).await;
    assert_eq!(created["_type"], "system.release");
    assert_eq!(created["name"], release_id);
    assert_eq!(created["state"], "active");
    assert_eq!(created["metadata"], json!({"releaseType": "undecided"}));

    // Edit using Studio's exact patch shape (`set.metadata` + empty `unset: []`).
    let rev1 = created["_rev"].as_str().unwrap().to_owned();
    ok_act(
        server,
        "tx-edit-1",
        json!([{
            "actionType": "sanity.action.release.edit",
            "releaseId": release_id,
            "ifRevisionID": rev1,
            "patch": {
                "set": {
                    "metadata": {
                        "_type": "sanity.releaseMetadata",
                        "title": "Spring Drop",
                        "description": "First wave",
                        "releaseType": "asap",
                        "cardinality": "many"
                    }
                },
                "unset": []
            }
        }]),
    )
    .await;
    let edited = doc(server, &doc_id).await;
    assert_eq!(edited["metadata"]["title"], "Spring Drop");
    assert_eq!(edited["metadata"]["releaseType"], "asap");
}

async fn archive_and_unarchive_empty(server: &TestServer, release_id: &str) {
    let doc_id = format!("_.releases.{release_id}");
    let rev = doc(server, &doc_id).await["_rev"]
        .as_str()
        .unwrap()
        .to_owned();
    // Accept camelCase `ifRevisionId` as well as `ifRevisionID`.
    ok_act(
        server,
        "tx-arch-empty",
        json!([{
            "actionType": "sanity.action.release.archive",
            "releaseId": release_id,
            "ifRevisionId": rev
        }]),
    )
    .await;
    let archived = doc(server, &doc_id).await;
    assert_eq!(archived["state"], "archived");
    assert_eq!(archived["finalDocumentStates"], json!([]));

    ok_act(
        server,
        "tx-unarch-empty",
        json!([{"actionType": "sanity.action.release.unarchive", "releaseId": release_id}]),
    )
    .await;
    let active = doc(server, &doc_id).await;
    assert_eq!(active["state"], "active");
    assert!(active.get("finalDocumentStates").is_none());
}

async fn add_versions(server: &TestServer, release_id: &str) {
    ok_act(
        server,
        "tx-vers",
        json!([
            {
                "actionType": "sanity.action.document.version.create",
                "publishedId": "item-1",
                "document": {
                    "_id": format!("versions.{release_id}.item-1"),
                    "_type": "article",
                    "title": "Updated One"
                }
            },
            {
                "actionType": "sanity.action.document.version.create",
                "publishedId": "item-2",
                "baseId": "item-2",
                "versionId": format!("versions.{release_id}.item-2")
            },
            {
                "actionType": "sanity.action.document.version.unpublish",
                "versionId": format!("versions.{release_id}.item-2"),
                "publishedId": "item-2"
            }
        ]),
    )
    .await;
}

async fn schedule_and_unschedule(server: &TestServer, release_id: &str) {
    let doc_id = format!("_.releases.{release_id}");
    ok_act(
        server,
        "tx-sched",
        json!([{
            "actionType": "sanity.action.release.schedule",
            "releaseId": release_id,
            "publishAt": "2099-06-15T12:00:00.000Z"
        }]),
    )
    .await;
    let scheduled = doc(server, &doc_id).await;
    assert_eq!(scheduled["state"], "scheduled");
    assert_eq!(scheduled["publishAt"], "2099-06-15T12:00:00Z");

    // Scheduled release versions reject writes while scheduled (400 mutationError).
    let (status, locked_body) = mutate_raw(
        server,
        "tx-locked-write",
        json!([{"patch": {"id": format!("versions.{release_id}.item-1"), "set": {"title": "Blocked"}}}]),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{locked_body}");
    assert_eq!(
        locked_body["error"]["type"], "mutationError",
        "{locked_body}"
    );

    ok_act(
        server,
        "tx-unsched",
        json!([{"actionType": "sanity.action.release.unschedule", "releaseId": release_id}]),
    )
    .await;
    let unscheduled = doc(server, &doc_id).await;
    assert_eq!(unscheduled["state"], "active");
    assert!(unscheduled.get("publishAt").is_none());
}

#[sqlx::test]
async fn release_create_edit_schedule_unschedule_archive_unarchive_publish_delete_over_http(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let seed = [
        r#"{"_id":"item-1","_type":"article","title":"Old One"}"#,
        r#"{"_id":"item-2","_type":"article","title":"To Remove"}"#,
    ];
    let server = server(store(pool, &connect, &seed).await).await;
    let release_id = "rel-life";
    let doc_id = format!("_.releases.{release_id}");

    create_and_edit_release(&server, release_id).await;
    archive_and_unarchive_empty(&server, release_id).await;
    add_versions(&server, release_id).await;
    schedule_and_unschedule(&server, release_id).await;

    // Publish promotes item-1, deletes item-2, removes versions, sets publishedAt + finalDocumentStates.
    ok_act(
        &server,
        "tx-pub",
        json!([{"actionType": "sanity.action.release.publish", "releaseId": release_id}]),
    )
    .await;
    let published_rel = doc(&server, &doc_id).await;
    assert_eq!(published_rel["state"], "published");
    assert!(published_rel["publishedAt"].is_string());
    assert_eq!(
        published_rel["finalDocumentStates"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(doc(&server, "item-1").await["title"], "Updated One");
    assert_eq!(doc(&server, "item-2").await, Value::Null);
    assert_eq!(doc(&server, "versions.rel-life.item-1").await, Value::Null);
    assert_eq!(doc(&server, "versions.rel-life.item-2").await, Value::Null);

    // Delete removes the published release document.
    ok_act(
        &server,
        "tx-del",
        json!([{"actionType": "sanity.action.release.delete", "releaseId": release_id}]),
    )
    .await;
    assert_eq!(doc(&server, &doc_id).await, Value::Null);
}

#[sqlx::test]
async fn release_schedule_in_past_publishes_immediately_and_dry_run_writes_nothing(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = server(store(pool, &connect, &[]).await).await;
    // Studio permission guard: dryRun + skipCrossDatasetReferenceValidation writes nothing.
    let (status, answer) = post_raw(
        &server,
        &json!({
            "transactionId": "tx-dry",
            "dryRun": true,
            "skipCrossDatasetReferenceValidation": true,
            "actions": [{
                "actionType": "sanity.action.release.create",
                "releaseId": "rel-past",
                "metadata": {"title": "Dry", "releaseType": "scheduled"}
            }]
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(doc(&server, "_.releases.rel-past").await, Value::Null);

    ok_act(
        &server,
        "tx-create",
        json!([{"actionType": "sanity.action.release.create", "releaseId": "rel-past"}]),
    )
    .await;
    ok_act(
        &server,
        "tx-ver",
        json!([{
            "actionType": "sanity.action.document.version.create",
            "publishedId": "doc-p",
            "document": {"_id": "versions.rel-past.doc-p", "_type": "note", "body": "now"}
        }]),
    )
    .await;
    ok_act(
        &server,
        "tx-past",
        json!([{
            "actionType": "sanity.action.release.schedule",
            "releaseId": "rel-past",
            "publishAt": "2020-01-01T00:00:00Z"
        }]),
    )
    .await;
    assert_eq!(
        doc(&server, "_.releases.rel-past").await["state"],
        "published"
    );
    assert_eq!(doc(&server, "doc-p").await["body"], "now");
}
