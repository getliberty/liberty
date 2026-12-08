//! Pure history squashing beyond retention (`createSquashed`, M5 Task H1).

use std::sync::Arc;

use futures_util::TryStreamExt;
use liberty_core::{Rev, Timestamp};
use liberty_store::{
    HistoryDocument, HistoryTransaction, ReadAccess, Seq, apply_effect, squash_transactions,
};
use liberty_value::Value;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::{all, lake};

/// Squashes older transactions (creates, patches, deletes, delete+recreate,
/// multi-document family, exact key order & number text) into one
/// `createSquashed` per surviving document, and verifies repeated squashing
/// preserves `createdBy`, `createdAt`, and `authors`.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn squash_older_transactions_into_create_squashed(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let txns_in: &[(&str, &str, &str)] = &[
        // Create published `a` with exact non-sorted keys and exact number text,
        // plus draft `drafts.a`, plus ephemeral `gone` that gets deleted.
        (
            "t1",
            "u-alice",
            r#"[
                {"create":{"_id":"a","_type":"post","zeta":1.25,"alpha":-0.125,"mid":"v1"}},
                {"create":{"_id":"drafts.a","_type":"post","title":"draft-v1"}},
                {"create":{"_id":"gone","_type":"post","temp":true}}
            ]"#,
        ),
        // Patch `a` and `drafts.a` by a second author, delete `gone`.
        (
            "t2",
            "u-bob",
            r#"[
                {"patch":{"id":"a","set":{"mid":"v2"}}},
                {"patch":{"id":"drafts.a","set":{"title":"draft-v2"}}},
                {"delete":{"id":"gone"}}
            ]"#,
        ),
        // Create version in release `r1`, plus create `reborn`.
        (
            "t3",
            "u-carol",
            r#"[
                {"create":{"_id":"versions.r1.a","_type":"post","title":"rel-v1"}},
                {"create":{"_id":"reborn","_type":"post","gen":1}}
            ]"#,
        ),
        // Delete `reborn`, patch `a` again by u-alice (deduplicated in authors).
        (
            "t4",
            "u-alice",
            r#"[
                {"delete":{"id":"reborn"}},
                {"patch":{"id":"a","set":{"mid":"v3"}}}
            ]"#,
        ),
        // Re-create `reborn` by u-dave.
        (
            "t5",
            "u-dave",
            r#"[{"create":{"_id":"reborn","_type":"post","gen":2}}]"#,
        ),
    ];
    let lake = lake(pool, &connect, txns_in).await;
    let history: Vec<HistoryTransaction> = lake
        .store
        .history_transactions(&lake.ds, ReadAccess::All, all())
        .into_stream()
        .try_collect()
        .await
        .unwrap();
    assert_eq!(history.len(), 5);

    let squashed = squash_transactions(&history).unwrap();
    let ids: Vec<String> = squashed.iter().map(|s| s.id.to_string()).collect();
    assert_eq!(
        ids,
        ["a", "drafts.a", "reborn", "versions.r1.a"],
        "deleted doc `gone` must be omitted; surviving docs in id order"
    );

    // Check `a`: exact key order, exact number text, deduplicated authors, createdBy/At.
    let doc_a = &squashed[0];
    assert_eq!(doc_a.created_by, "u-alice");
    assert_eq!(doc_a.created_at, history[0].committed_at);
    assert_eq!(doc_a.authors, ["u-alice", "u-bob"]);
    assert_eq!(doc_a.last_txn.as_str(), "t4");
    assert_eq!(doc_a.last_seq, history[3].seq);
    let stored_a = lake.body("a").await.unwrap();
    assert_eq!(
        doc_a.document.get("mid").and_then(Value::as_str),
        Some("v3")
    );
    // Exact number formatting (`1.25`, `-0.125`) and key order match the live stored body.
    let a_json = doc_a.document.to_json_string();
    assert!(
        a_json.contains(r#""zeta":1.25"#),
        "number text lost: {a_json}"
    );
    assert!(
        a_json.contains(r#""alpha":-0.125"#),
        "number text lost: {a_json}"
    );
    let z_pos = a_json.find(r#""zeta""#).unwrap();
    let a_pos = a_json.find(r#""alpha""#).unwrap();
    assert!(z_pos < a_pos, "key order must be preserved: {a_json}");
    assert_eq!(
        Value::from_slice(stored_a.as_bytes())
            .unwrap()
            .as_object()
            .unwrap()
            .without("_rev")
            .iter()
            .map(|(k, v)| (k.as_str().to_owned(), v.to_json_string()))
            .collect::<Vec<_>>(),
        doc_a
            .document
            .as_object()
            .unwrap()
            .without("_rev")
            .iter()
            .map(|(k, v)| (k.as_str().to_owned(), v.to_json_string()))
            .collect::<Vec<_>>(),
        "squashed body must match live stored body (key order and values)"
    );

    // Check `createSquashed` mutation wire shape (WP §7.2).
    let mutation = doc_a.to_mutation();
    let inner = mutation.get("createSquashed").expect("createSquashed key");
    assert_eq!(
        inner.get("createdBy").and_then(Value::as_str),
        Some("u-alice")
    );
    assert_eq!(
        inner.get("createdAt").and_then(Value::as_str),
        Some(history[0].committed_at.event_text().as_str())
    );
    assert_eq!(
        inner.get("document").map(Value::to_json_string),
        Some(a_json.clone())
    );

    // Effects round-trip through `apply_effect` (D2) from null -> doc -> null.
    let (apply, revert) = doc_a.effects().unwrap();
    let rev4: Rev = "t4".parse().unwrap();
    let rebuilt = apply_effect(&Value::Null, &apply, &rev4).unwrap();
    assert_eq!(rebuilt.to_json_string(), a_json);
    assert!(matches!(
        apply_effect(&rebuilt, &revert, &rev4).unwrap(),
        Value::Null
    ));

    // Check `reborn`: delete + re-create resets incarnation metadata to t5 (u-dave).
    let reborn = &squashed[2];
    assert_eq!(reborn.created_by, "u-dave");
    assert_eq!(reborn.created_at, history[4].committed_at);
    assert_eq!(reborn.authors, ["u-dave"]);
    assert_eq!(
        reborn.document.get("gen").map(Value::to_json_string),
        Some("2".to_owned())
    );

    // Repeated squashing carries forward prior createSquashed authors/createdBy/createdAt.
    let mut eff_obj = liberty_value::Object::new();
    eff_obj.insert("apply", apply.to_value());
    eff_obj.insert("revert", revert.to_value());
    let squashed_txn = HistoryTransaction {
        seq: Seq::from(4),
        txn: "t4".parse().unwrap(),
        committed_at: doc_a.last_committed_at,
        author: Some("u-alice".to_owned()),
        documents: vec![HistoryDocument {
            id: doc_a.id.clone(),
            effects: Arc::from(Value::Object(eff_obj).to_json_string()),
        }],
        mutations: Some(Arc::from(format!("[{}]", mutation.to_json_string()))),
    };
    let next_patch_txn = HistoryTransaction {
        seq: Seq::from(6),
        txn: "t6".parse().unwrap(),
        committed_at: Timestamp::from_micros(
            i64::try_from(
                doc_a
                    .last_committed_at
                    .to_offset_date_time()
                    .unix_timestamp_nanos()
                    / 1_000,
            )
            .unwrap()
                + 1_000_000,
        )
        .unwrap(),
        author: Some("u-eve".to_owned()),
        documents: vec![HistoryDocument {
            id: doc_a.id.clone(),
            effects: Arc::from(r#"{"apply":[19,0],"revert":[19,0]}"#),
        }],
        mutations: None,
    };
    let resquashed = squash_transactions(&[squashed_txn, next_patch_txn]).unwrap();
    assert_eq!(resquashed.len(), 1);
    assert_eq!(resquashed[0].created_by, "u-alice");
    assert_eq!(resquashed[0].created_at, history[0].committed_at);
    assert_eq!(resquashed[0].authors, ["u-alice", "u-bob", "u-eve"]);
    assert_eq!(resquashed[0].last_txn.as_str(), "t6");
}

fn synthetic_txn(effects: &str, mutations: Option<&str>) -> HistoryTransaction {
    HistoryTransaction {
        seq: Seq::from(1),
        txn: "t1".parse().unwrap(),
        committed_at: Timestamp::from_micros(1_000_000).unwrap(),
        author: Some("u1".to_owned()),
        documents: vec![HistoryDocument {
            id: "a".parse().unwrap(),
            effects: Arc::from(effects),
        }],
        mutations: mutations.map(Arc::from),
    }
}

#[test]
fn squash_rejects_malformed_mutations_and_effects() {
    let valid_create = r#"{"apply":[0,{"_id":"a","_type":"post"}],"revert":[0,null]}"#;
    let cases: &[(&str, &str, Option<&str>)] = &[
        (
            "non-array mutations",
            valid_create,
            Some(r#"{"not":"array"}"#),
        ),
        (
            "createSquashed missing document._id",
            valid_create,
            Some(
                r#"[{"createSquashed":{"authors":["u1"],"createdBy":"u1","createdAt":"2026-01-01T00:00:00Z","document":{"_type":"post"}}}]"#,
            ),
        ),
        (
            "createSquashed non-string author",
            valid_create,
            Some(
                r#"[{"createSquashed":{"authors":["u1",42],"createdBy":"u1","createdAt":"2026-01-01T00:00:00Z","document":{"_id":"a","_type":"post"}}}]"#,
            ),
        ),
        (
            "missing apply key in effects",
            r#"{"revert":[0,null]}"#,
            None,
        ),
        ("malformed effects JSON", "{not-json", None),
        (
            "non-object effect result",
            r#"{"apply":[0,123],"revert":[0,null]}"#,
            None,
        ),
    ];
    for &(label, effects, mutations) in cases {
        let txn = synthetic_txn(effects, mutations);
        let err = squash_transactions(&[txn]).unwrap_err();
        assert!(
            matches!(err, liberty_store::StoreError::InvalidStoredValue { .. }),
            "{label}: expected InvalidStoredValue, got {err:?}"
        );
    }
}
