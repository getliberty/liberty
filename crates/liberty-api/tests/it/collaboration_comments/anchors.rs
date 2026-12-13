//! Portable Text inline anchor resolution, reference weakening, deprecated
//! `range` validation, and read-grant enforcement on live anchor lookups.

use http::StatusCode;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::harness::{CollabEnv, GLOBAL_HOST, P1_HOST, QS_P1, msg};

#[sqlx::test]
async fn inline_portable_text_anchors_live_field_value_and_deprecated_range(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = CollabEnv::new(pool, &connect).await;
    let admin = env
        .create_session("alice", &[("p1", "administrator")])
        .await;

    // Seed a live content document with Portable Text for live anchor resolution.
    let (st, _) = env
        .req(
            "POST",
            P1_HOST,
            "/v2025-02-19/data/mutate/d1?visibility=sync",
            Some(&admin),
            &json!({
                "mutations": [{
                    "create": {
                        "_id": "drafts.doc-1",
                        "_type": "article",
                        "body": [{
                            "_type": "block",
                            "_key": "b1",
                            "markDefs": [{"_key": "lk1", "_type": "link", "ref": {"_type": "reference", "_ref": "other-doc"}}],
                            "children": [{"_type": "span", "_key": "s1", "text": "Hi 👋 World again"}]
                        }]
                    }
                }]
            }),
        )
        .await;
    assert_eq!(st, StatusCode::OK);

    // 1. Resolve anchor from LIVE content document (UTF-16 emoji offsets: 👋 is 3..5, World is 6..11).
    let (st, created) = env
        .req(
            "POST",
            P1_HOST,
            &format!("/v2026-07-18/collaboration/comments?{QS_P1}&transactionId=txn-c1"),
            Some(&admin),
            &json!({
                "_id": "comment-1",
                "threadId": "thread-1",
                "message": msg("Check this emoji"),
                "context": {"source": "studio"},
                "target": {
                    "documentId": "drafts.doc-1",
                    "documentType": "article",
                    "path": "body",
                    "anchor": {
                        "type": "portable-text",
                        "start": {"_key": "b1", "offset": 3},
                        "end": {"_key": "b1", "offset": 11}
                    }
                }
            }),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "create failed: {created}");
    assert_eq!(created["transactionId"], json!("txn-c1"));
    let doc = &created["results"][0]["document"];
    assert_eq!(doc["_id"], json!("comment-1"));
    assert_eq!(doc["_type"], json!("sanity.comment"));
    assert_eq!(doc["_system"]["createdBy"], json!("alice"));
    assert_eq!(doc["status"], json!("open"));
    assert_eq!(
        doc["target"]["document"]["_ref"],
        json!("dataset:p1.d1:doc-1")
    );
    assert_eq!(doc["target"]["sourceDocumentId"], json!("drafts.doc-1"));
    assert_eq!(
        doc["target"]["path"]["selection"]["value"][0]["text"],
        json!("Hi \u{F000}👋 World\u{F001} again")
    );
    assert_eq!(
        doc["contentSnapshot"][0]["markDefs"][0]["ref"]["_weak"],
        json!(true)
    );

    // 2. Create inline comment with explicit `fieldValue` on global host.
    let (st, created_fv) = env
        .req(
            "POST",
            GLOBAL_HOST,
            &format!("/v2026-07-18/collaboration/comments?{QS_P1}"),
            Some(&admin),
            &json!({
                "_id": "comment-fv",
                "message": msg("Explicit blocks"),
                "target": {
                    "documentId": "doc-2",
                    "documentType": "article",
                    "path": "body",
                    "anchor": {
                        "type": "portable-text",
                        "start": {"_key": "bk", "offset": 6},
                        "end": {"_key": "bk", "offset": 11},
                        "fieldValue": [{
                            "_type": "block",
                            "_key": "bk",
                            "children": [{"_type": "span", "_key": "sp", "text": "Hello World!"}]
                        }]
                    }
                }
            }),
        )
        .await;
    assert_eq!(
        st,
        StatusCode::OK,
        "create with fieldValue failed: {created_fv}"
    );
    assert_eq!(
        created_fv["results"][0]["document"]["target"]["path"]["selection"]["value"][0]["text"],
        json!("Hello \u{F000}World\u{F001}!")
    );

    // 3. Deprecated invalid `range: null` + `fieldValue` -> 400 Boom with exact message.
    let (st, bad_range) = env
        .req(
            "PATCH",
            P1_HOST,
            &format!("/v2026-07-18/collaboration/comments/comment-1?{QS_P1}"),
            Some(&admin),
            &json!({"range": null, "fieldValue": [{"_type": "block", "_key": "b1"}]}),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{bad_range}");
    assert_eq!(
        bad_range["message"],
        json!("range is required when fieldValue is provided")
    );
}

#[sqlx::test]
async fn filtered_read_role_cannot_exfiltrate_denied_document_via_live_anchor(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = CollabEnv::new(pool, &connect).await;
    let p1_admin = env
        .create_session("admin-1", &[("p1", "administrator")])
        .await;
    env.create_role(
        "p1",
        "visible-only",
        r#"[{"filter":"visible == true","permissions":["read","create","update"]}]"#,
    )
    .await;
    let filtered = env
        .create_session("filtered-user", &[("p1", "visible-only")])
        .await;

    let (st, _) = env
        .req(
            "POST",
            P1_HOST,
            "/v2025-02-19/data/mutate/d1?visibility=sync",
            Some(&p1_admin),
            &json!({
                "mutations": [
                    {
                        "createOrReplace": {
                            "_id": "secret-doc",
                            "_type": "article",
                            "visible": false,
                            "body": [{"_type": "block", "_key": "s1", "children": [{"_type": "span", "text": "TOP SECRET TEXT"}]}]
                        }
                    },
                    {
                        "createOrReplace": {
                            "_id": "public-doc",
                            "_type": "article",
                            "visible": true,
                            "body": [{"_type": "block", "_key": "p1", "children": [{"_type": "span", "text": "Public text here"}]}]
                        }
                    }
                ]
            }),
        )
        .await;
    assert_eq!(st, StatusCode::OK);

    let (st, denied_anchor) = env
        .req(
            "POST",
            P1_HOST,
            &format!("/v2026-07-18/collaboration/comments?{QS_P1}"),
            Some(&filtered),
            &json!({
                "message": msg("Try exfil"),
                "target": {
                    "documentId": "secret-doc",
                    "documentType": "article",
                    "path": "body",
                    "anchor": {"type": "portable-text", "start": {"_key": "s1", "offset": 0}, "end": {"_key": "s1", "offset": 10}}
                }
            }),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{denied_anchor}");
    assert!(!denied_anchor.to_string().contains("TOP SECRET"));

    let (st, ok_anchor) = env
        .req(
            "POST",
            P1_HOST,
            &format!("/v2026-07-18/collaboration/comments?{QS_P1}"),
            Some(&filtered),
            &json!({
                "message": msg("Allowed anchor"),
                "target": {
                    "documentId": "public-doc",
                    "documentType": "article",
                    "path": "body",
                    "anchor": {"type": "portable-text", "start": {"_key": "p1", "offset": 0}, "end": {"_key": "p1", "offset": 6}}
                }
            }),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{ok_anchor}");
}
