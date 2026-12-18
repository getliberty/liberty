use serde_json::json;

use super::normalize::{Normalizer, Secret};

fn normalizer() -> Normalizer {
    Normalizer::new(vec![
        (Secret::ProjectId, "p1a2b3c4".to_owned()),
        (Secret::OrgId, "oQwErTy12".to_owned()),
        (Secret::Dataset, "oracle-0f3a9c".to_owned()),
        (Secret::UserId, "pZyXwVu".to_owned()),
        (Secret::Token, "skSECRETTOKEN".to_owned()),
    ])
}

#[test]
fn secrets_become_placeholders_in_values_keys_and_text() {
    let mut n = normalizer();
    let body = json!({
        "projectId": "p1a2b3c4",
        "datasetName": "oracle-0f3a9c-comments",
        "description": "Dataset \"oracle-0f3a9c\" of project p1a2b3c4 not found",
        "oracle-0f3a9c": {"organizationId": "oQwErTy12", "createdByUserId": "pZyXwVu"},
        "leak": "Bearer skSECRETTOKEN",
    });
    assert_eq!(
        n.normalize(body),
        json!({
            "projectId": "<projectId>",
            "datasetName": "<dataset>-comments",
            "description": "Dataset \"<dataset>\" of project <projectId> not found",
            "<dataset>": {"organizationId": "<orgId>", "createdByUserId": "<userId>"},
            "leak": "Bearer <token>",
        })
    );
}

#[test]
fn volatile_values_get_typed_placeholders_numbered_by_first_appearance() {
    let mut n = normalizer();
    let first = n.normalize(json!({
        "transactionId": "Tx9aaaaaaaaaaaaaaaaaaa",
        "results": [{"id": "abc", "document": {"_rev": "Tx9aaaaaaaaaaaaaaaaaaa", "_updatedAt": "2026-12-12T10:11:12Z"}}],
    }));
    assert_eq!(
        first,
        json!({
            "transactionId": "<txn:1>",
            "results": [{"id": "abc", "document": {"_rev": "<txn:1>", "_updatedAt": "<time>"}}],
        })
    );
    // A later answer that names the same revision, in a field or inside a
    // message, keeps the number; a new one gets the next.
    let second = n.normalize(json!({
        "error": {"description": "Document \"abc\" has unexpected revision ID (\"Tx9aaaaaaaaaaaaaaaaaaa\")"},
        "_rev": "Rv7bbbbbbbbbbbbbbbbbbb",
        "previousRev": "Tx9aaaaaaaaaaaaaaaaaaa",
        "createdAt": "2026-12-12T10:11:12.123456Z",
        "nextCursor": "",
    }));
    assert_eq!(
        second,
        json!({
            "error": {"description": "Document \"abc\" has unexpected revision ID (\"<txn:1>\")"},
            "_rev": "<rev:1>",
            "previousRev": "<txn:1>",
            "createdAt": "<time>",
            "nextCursor": "",
        })
    );
}

#[test]
fn normalizing_is_stable_across_runs_with_other_volatile_values() {
    let answer = |rev: &str, txn: &str| json!({"transactionId": txn, "document": {"_rev": rev}});
    let mut a = normalizer();
    let mut b = normalizer();
    assert_eq!(
        a.normalize(answer("r1xxxxxxxxxxxxxxxxxxxx", "t1xxxxxxxxxxxxxxxxxxxx")),
        b.normalize(answer("r2yyyyyyyyyyyyyyyyyyyy", "t2yyyyyyyyyyyyyyyyyyyy"))
    );
}

#[test]
fn render_fills_known_placeholders_and_refuses_unseen_ones() {
    let mut n = normalizer();
    n.normalize(json!({"_rev": "Rv7bbbbbbbbbbbbbbbbbbb"}));
    assert_eq!(
        n.render("/v1/data/doc/<dataset>?rev=<rev:1>")
            .expect("renders"),
        "/v1/data/doc/oracle-0f3a9c?rev=Rv7bbbbbbbbbbbbbbbbbbb"
    );
    assert_eq!(
        n.render_value(&json!({"resourceId": "<projectId>.<dataset>", "ifRevisionID": "<rev:1>"}))
            .expect("renders"),
        json!({"resourceId": "p1a2b3c4.oracle-0f3a9c", "ifRevisionID": "Rv7bbbbbbbbbbbbbbbbbbb"})
    );
    let unseen = n
        .render("/v1/x?rev=<rev:2>")
        .expect_err("unseen placeholder");
    assert!(unseen.to_string().contains("<rev:2>"), "{unseen}");
}

#[test]
fn the_leak_check_names_the_secret_kind_never_its_value() {
    let n = normalizer();
    assert!(n.refuse_leaks("{\"projectId\":\"<projectId>\"}").is_ok());
    let leak = n
        .refuse_leaks("{\"x\":\"skSECRETTOKEN\"}")
        .expect_err("leak");
    assert!(leak.to_string().contains("token"), "{leak}");
    assert!(!leak.to_string().contains("skSECRETTOKEN"), "{leak}");
}

#[test]
fn a_value_the_request_chose_stays_visible() {
    let mut n = normalizer();
    n.keep_request(&json!({"mutations": [], "transactionId": "oracle-txn-1"}));
    assert_eq!(
        n.normalize(json!({"transactionId": "oracle-txn-1"})),
        json!({"transactionId": "oracle-txn-1"})
    );
}

/// The hosted API orders the keys of one error body differently from call
/// to call; a fixture sorts them, so a re-recording is identical.
#[test]
fn object_keys_are_sorted() {
    let mut n = normalizer();
    let text = serde_json::to_string(
        &n.normalize(json!({"statusCode": 404, "error": "x", "message": "y"})),
    )
    .expect("renders");
    assert_eq!(text, r#"{"error":"x","message":"y","statusCode":404}"#);
}

/// A query answer's `syncTags` (`sanitySyncTags` in GraphQL) and its timing
/// `ms` differ on every call.
#[test]
fn sync_tags_and_timings_get_placeholders() {
    let mut n = normalizer();
    assert_eq!(
        n.normalize(json!({"result": [], "syncTags": ["s1:kLPp2g", "s1:abc"], "ms": 3})),
        json!({"ms": "<ms>", "result": [], "syncTags": ["<syncTag:1>", "<syncTag:2>"]})
    );
    assert_eq!(
        n.normalize(json!({"extensions": {"sanitySyncTags": ["s1:xyz"]}})),
        json!({"extensions": {"sanitySyncTags": ["<syncTag:3>"]}})
    );
}

/// Other people's user ids (a group's members, an author) never reach a
/// fixture; the token's own user keeps its secret placeholder.
#[test]
fn other_users_get_typed_placeholders() {
    let mut n = normalizer();
    assert_eq!(
        n.normalize(json!({"members": ["pOwner123", "pZyXwVu"], "author": "pOwner123", "createdByUserId": "pOther9"})),
        json!({"author": "<user:1>", "createdByUserId": "<user:2>", "members": ["<user:1>", "<userId>"]})
    );
}

/// An uploaded asset's id is learnt from the upload answer, hides inside its
/// `_id`, `path` and `url`, and renders back into a later CDN path.
#[test]
fn asset_ids_get_placeholders_and_render_back() {
    let mut n = normalizer();
    let sha1 = "0c6d4b7c9b2e1f3a5d8e7f6a1b2c3d4e5f6a7b8c";
    let answer = json!({"document": {
        "_id": format!("image-{sha1}-400x200-jpg"),
        "assetId": sha1,
        "url": format!("https://cdn.example.test/images/p1a2b3c4/oracle-0f3a9c/{sha1}-400x200.jpg"),
    }});
    assert_eq!(
        n.normalize(answer),
        json!({"document": {
            "_id": "image-<asset:1>-400x200-jpg",
            "assetId": "<asset:1>",
            "url": "https://cdn.example.test/images/<projectId>/<dataset>/<asset:1>-400x200.jpg",
        }})
    );
    assert_eq!(
        n.render("/images/<projectId>/<dataset>/<asset:1>-400x200.jpg")
            .expect("renders"),
        format!("/images/p1a2b3c4/oracle-0f3a9c/{sha1}-400x200.jpg")
    );
}

/// Two serializations of one body.
fn both_orders(first: &str, second: &str) -> [String; 2] {
    [first, second].map(|text| {
        let value: serde_json::Value = serde_json::from_str(text).expect("JSON");
        serde_json::to_string(&normalizer().normalize(value)).expect("renders")
    })
}

/// The hosted API varies key order; placeholder numbers must not follow it.
#[test]
fn placeholder_numbers_do_not_depend_on_key_order() {
    let [a, b] = both_orders(
        r#"{"previousRev":"Paaaaaaa","_rev":"Raaaaaaa","nextCursor":"c1"}"#,
        r#"{"nextCursor":"c1","_rev":"Raaaaaaa","previousRev":"Paaaaaaa"}"#,
    );
    assert_eq!(a, b);
}

/// A transaction id that is also the new `_rev` is always a `<txn:n>`,
/// whichever key comes first.
#[test]
fn a_transaction_id_named_as_a_revision_is_a_txn() {
    let [a, b] = both_orders(
        r#"{"transactionId":"Tbbbbbbb","results":[{"document":{"_rev":"Tbbbbbbb"}}]}"#,
        r#"{"results":[{"document":{"_rev":"Tbbbbbbb"}}],"transactionId":"Tbbbbbbb"}"#,
    );
    assert_eq!(a, b);
    assert_eq!(
        a,
        r#"{"results":[{"document":{"_rev":"<txn:1>"}}],"transactionId":"<txn:1>"}"#
    );
}

/// Upload and workflow ids differ on every run.
#[test]
fn upload_and_workflow_ids_get_placeholders() {
    let mut n = normalizer();
    assert_eq!(
        n.normalize(json!({"uploadId": "u-123abc", "workflowId": "wf-9z"})),
        json!({"uploadId": "<upload:1>", "workflowId": "<workflow:1>"})
    );
}

/// A volatile value that contains an earlier, shorter one is replaced whole.
#[test]
fn volatile_values_are_replaced_longest_first() {
    let mut n = normalizer();
    n.normalize(json!({"_rev": "abcdefgh"}));
    assert_eq!(
        n.normalize(json!({"transactionId": "abcdefgh-2", "note": "after abcdefgh-2"})),
        json!({"transactionId": "<txn:1>", "note": "after <txn:1>"})
    );
}

/// A kept archive's string over the digest threshold becomes its digest in
/// place: the line keeps its key order and every other byte.
#[test]
fn long_strings_become_digests_in_place() {
    use sha2::Digest as _;

    let long = "ab\"c\u{e9}".repeat(20_000);
    let literal = serde_json::to_string(&long).expect("a JSON string");
    let line = format!("{{\"z\":1,\"padding\":{literal},\"a\":\"short \\\"q\\\"\"}}\n");
    let digest = hex::encode(sha2::Sha256::digest(long.as_bytes()));
    assert_eq!(
        Normalizer::digest_long_strings(&line).expect("digests"),
        format!(
            "{{\"z\":1,\"padding\":\"<sha256:{digest} bytes:{}>\",\"a\":\"short \\\"q\\\"\"}}\n",
            long.len()
        )
    );
}

/// Another user's id a probe learnt never reaches a kept archive either.
#[test]
fn a_kept_archive_never_shows_a_learnt_user_id() {
    let mut n = normalizer();
    n.normalize(json!({"author": "pOwner123"}));
    assert_eq!(
        n.scrub("{\"_createdBy\":\"pOwner123\",\"p\":\"p1a2b3c4\"}"),
        "{\"_createdBy\":\"<user:1>\",\"p\":\"<projectId>\"}"
    );
}

/// Listener names and bound hook ids normalize cleanly and redact secrets.
#[test]
fn listener_names_and_bound_hook_ids_normalize_cleanly() {
    use super::normalize::Volatile;

    let mut n = normalizer();
    n.bind(Volatile::Hook, "hk_9a8b7c");
    assert_eq!(
        n.render("/v2025-08-04/hooks/projects/<projectId>/<hook:1>")
            .expect("renders"),
        "/v2025-08-04/hooks/projects/p1a2b3c4/hk_9a8b7c"
    );
    let body = n.normalize(json!({
        "listenerName": "lst-random-1",
        "id": "hk_9a8b7c",
        "projectId": "p1a2b3c4",
        "dataset": "oracle-0f3a9c",
    }));
    assert_eq!(
        body,
        json!({
            "dataset": "<dataset>",
            "id": "<hook:1>",
            "listenerName": "<listener:1>",
            "projectId": "<projectId>",
        })
    );
    assert!(n.refuse_leaks(&body.to_string()).is_ok());
}
