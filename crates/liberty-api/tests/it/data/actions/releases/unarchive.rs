//! `release.unarchive` over HTTP restores archived version documents from
//! H2's `lastRevision` history (M5-R3).

use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::ok_act;
use crate::data::actions::support::doc;
use crate::data::lake::{server, store};

#[sqlx::test]
async fn unarchive_restores_from_history(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, &[]).await).await;
    ok_act(
        &server,
        "tx-c",
        json!([{"actionType": "sanity.action.release.create", "releaseId": "rel-arch"}]),
    )
    .await;
    ok_act(
        &server,
        "tx-v1",
        json!([
            {
                "actionType": "sanity.action.document.version.create",
                "publishedId": "doc-a",
                "document": {"_id": "versions.rel-arch.doc-a", "_type": "note", "body": "v1"}
            },
            {
                "actionType": "sanity.action.document.version.create",
                "publishedId": "doc-b",
                "document": {"_id": "versions.rel-arch.doc-b", "_type": "note", "body": "beta"}
            }
        ]),
    )
    .await;
    // Edit doc-a so history has multiple revisions before archiving.
    ok_act(
        &server,
        "tx-v2",
        json!([{
            "actionType": "sanity.action.document.edit",
            "draftId": "versions.rel-arch.doc-a",
            "publishedId": "doc-a",
            "patch": {"set": {"body": "v2-final"}}
        }]),
    )
    .await;

    ok_act(
        &server,
        "tx-arch",
        json!([{"actionType": "sanity.action.release.archive", "releaseId": "rel-arch"}]),
    )
    .await;
    assert_eq!(
        doc(&server, "_.releases.rel-arch").await["state"],
        "archived"
    );
    assert_eq!(doc(&server, "versions.rel-arch.doc-a").await, Value::Null);
    assert_eq!(doc(&server, "versions.rel-arch.doc-b").await, Value::Null);

    // Immediately unarchive over HTTP: sequencer flushes and H2 `lastRevision` restores both docs.
    ok_act(
        &server,
        "tx-unarch",
        json!([{"actionType": "sanity.action.release.unarchive", "releaseId": "rel-arch"}]),
    )
    .await;
    let rel = doc(&server, "_.releases.rel-arch").await;
    assert_eq!(rel["state"], "active");
    assert!(rel.get("finalDocumentStates").is_none());
    assert_eq!(
        doc(&server, "versions.rel-arch.doc-a").await["body"],
        "v2-final"
    );
    assert_eq!(
        doc(&server, "versions.rel-arch.doc-b").await["body"],
        "beta"
    );

    // Edit again, archive a second time, and unarchive again to confirm history tracks the latest state.
    ok_act(
        &server,
        "tx-v3",
        json!([{
            "actionType": "sanity.action.document.edit",
            "draftId": "versions.rel-arch.doc-a",
            "publishedId": "doc-a",
            "patch": {"set": {"body": "v3-restored"}}
        }]),
    )
    .await;
    ok_act(
        &server,
        "tx-arch-2",
        json!([{"actionType": "sanity.action.release.archive", "releaseId": "rel-arch"}]),
    )
    .await;
    ok_act(
        &server,
        "tx-unarch-2",
        json!([{"actionType": "sanity.action.release.unarchive", "releaseId": "rel-arch"}]),
    )
    .await;
    assert_eq!(
        doc(&server, "versions.rel-arch.doc-a").await["body"],
        "v3-restored"
    );
}
