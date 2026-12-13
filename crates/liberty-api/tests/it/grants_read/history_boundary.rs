//! Regression tests for M5-G2a audit blockers B2 (per-document
//! `Permission::History` grants) and B3 (history transactions grant-boundary
//! redaction of `effects` and `mutations`).

use std::time::Duration;

use futures_util::TryStreamExt as _;
use http::StatusCode;
use liberty_auth::{
    CompiledGrants, GrantSpec, Identity, Permission, PermissionSet, Role, RoleDefinition, RoleName,
};
use liberty_core::DatasetScope;
use liberty_store::{ReadAccess, TransactionsRequest};
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::fixture::{GrantEnv, result_ids};

async fn wait_for_txn(env: &GrantEnv, txn_id: &str) {
    let scope = DatasetScope {
        project: "p1".parse().unwrap(),
        dataset: "d1".parse().unwrap(),
    };
    let ds = env.store.dataset(&scope).await.unwrap();
    let txn = txn_id.parse().unwrap();
    for _ in 0..100 {
        if env.store.seq_of(&ds, &txn).await.unwrap().is_some() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("transaction {txn_id} was not sequenced in time");
}

#[sqlx::test]
async fn history_enforces_per_document_history_grant(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = GrantEnv::new(pool, &connect, &[]).await;
    let (st, _) = env
        .post_json(
            "/v2025-02-19/data/mutate/d1?visibility=sync",
            Some(&env.admin_token),
            &json!({
                "transactionId": "b2tx1",
                "mutations": [
                    {"create": {"_id": "pub-1", "_type": "public", "title": "Open"}},
                    {"create": {"_id": "sec-1", "_type": "secret", "title": "ReadOnlySecret"}}
                ]
            }),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    wait_for_txn(&env, "b2tx1").await;

    env.create_role(
        "split-history",
        "Split History",
        r#"[
            {"filter":"_type == \"public\"","permissions":["read","history"]},
            {"filter":"_type == \"secret\"","permissions":["read"]}
        ]"#,
    )
    .await;
    let caller = env.session_for("u-b2", "split-history").await;

    let (st, q) = env
        .get_json(
            "/v2025-02-19/data/query/d1?query=*%7Corder(_id)&perspective=raw",
            Some(&caller),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{q}");
    assert_eq!(result_ids(&q), ["pub-1", "sec-1"]);

    let (st, docs) = env
        .get_json(
            "/v2025-02-19/data/history/d1/documents/pub-1,sec-1?revision=b2tx1",
            Some(&caller),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{docs}");
    let ids: Vec<&str> = docs["documents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["_id"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        ["pub-1"],
        "secret without history grant leaked: {docs}"
    );

    let (st, txns) = env
        .get_text(
            "/v2025-02-19/data/history/d1/transactions?excludeContent=true&excludeMutations=false",
            Some(&caller),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{txns}");
    assert!(
        txns.contains("pub-1") && !txns.contains("sec-1") && !txns.contains("ReadOnlySecret"),
        "{txns}"
    );

    let (st, sec_ev) = env
        .get_json(
            "/v2025-02-19/data/history/d1/events/documents/sec-1",
            Some(&caller),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{sec_ev}");
    // An ungranted id reads like one that never existed (fixture `history-events`).
    assert_eq!(sec_ev["events"], json!({}));

    let (st, pub_ev) = env
        .get_json(
            "/v2025-02-19/data/history/d1/events/documents/pub-1",
            Some(&caller),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{pub_ev}");
    assert_ne!(pub_ev["events"]["pub-1"], json!([]));
}

#[sqlx::test]
async fn history_transactions_grant_boundary_redacts_effects_and_mutations(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = GrantEnv::new(pool, &connect, &[]).await;
    for (txn, mutations) in [
        (
            "b3tx1",
            json!([{"create":{"_id":"b3-doc","_type":"post","visible":false,"secret":"TOP_SECRET_R1"}}]),
        ),
        (
            "b3tx2",
            json!([{"patch":{"id":"b3-doc","set":{"visible":true,"secret":"public_r2"}}}]),
        ),
        (
            "b3tx3",
            json!([{"patch":{"id":"b3-doc","set":{"visible":false,"secret":"TOP_SECRET_R3"}}}]),
        ),
    ] {
        let (st, _) = env
            .post_json(
                "/v2025-02-19/data/mutate/d1?visibility=sync",
                Some(&env.admin_token),
                &json!({"transactionId": txn, "mutations": mutations}),
            )
            .await;
        assert_eq!(st, StatusCode::OK);
    }
    wait_for_txn(&env, "b3tx3").await;

    env.create_role(
        "visible-b3",
        "Visible B3",
        r#"[{"filter":"visible == true","permissions":["read","history"]}]"#,
    )
    .await;
    let caller = env.session_for("u-b3", "visible-b3").await;

    let def = RoleDefinition {
        name: RoleName::new("visible-b3").unwrap(),
        title: "Visible B3".into(),
        grants: vec![GrantSpec {
            filter: "visible == true".into(),
            permissions: PermissionSet::from_slice(&[Permission::Read, Permission::History]),
        }],
    };
    let compiled = CompiledGrants::compile(&def).unwrap();
    let id = Identity {
        user: None,
        role: Role::Viewer,
        role_names: [def.name].into(),
    };
    let scope = DatasetScope {
        project: "p1".parse().unwrap(),
        dataset: "d1".parse().unwrap(),
    };
    let access = ReadAccess::Granted(compiled.history_grant(&id, &scope).unwrap());
    let ds = env.store.dataset(&scope).await.unwrap();
    let req = TransactionsRequest {
        ids: None,
        identified_only: false,
        authors: None,
        from: None,
        to: None,
        from_time: None,
        to_time: None,
        reverse: false,
        limit: None,
        mutations: true,
    };
    let txns: Vec<_> = env
        .store
        .history_transactions(&ds, access, req)
        .into_stream()
        .try_collect()
        .await
        .unwrap();
    let txn_ids: Vec<&str> = txns.iter().map(|t| t.txn.as_str()).collect();
    assert_eq!(txn_ids, ["b3tx2", "b3tx3"], "R1 hidden; R2 & R3 sanitized");
    for txn in &txns {
        let muts = txn.mutations.as_deref().unwrap_or("");
        assert!(
            !muts.contains("TOP_SECRET_R1") && !muts.contains("TOP_SECRET_R3"),
            "mutation leak: {muts}"
        );
        for doc in &txn.documents {
            assert!(
                !doc.effects.contains("TOP_SECRET_R1") && !doc.effects.contains("TOP_SECRET_R3"),
                "effect leak: {}",
                doc.effects
            );
        }
    }
    assert!(
        txns[0]
            .mutations
            .as_deref()
            .unwrap()
            .contains("createOrReplace")
    );
    assert!(txns[1].mutations.as_deref().unwrap().contains("\"delete\""));

    let (st, text) = env
        .get_text(
            "/v2025-02-19/data/history/d1/transactions?excludeContent=true&excludeMutations=false",
            Some(&caller),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{text}");
    assert!(
        !text.contains("TOP_SECRET_R1") && !text.contains("TOP_SECRET_R3"),
        "HTTP leak: {text}"
    );
    assert!(
        text.contains("b3tx2") && text.contains("b3tx3") && !text.contains("b3tx1"),
        "{text}"
    );
}
