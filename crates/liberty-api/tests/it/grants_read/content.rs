//! Selected-project content reads share the HTTP grants and bounded results.

mod explain;

use http::StatusCode;
use liberty_api::{ProjectQuery, ProjectReads};
use liberty_core::{DatasetScope, Limits};
use liberty_manage::{Authenticated, Credentials, PrincipalResolver, ProjectIdentity};
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::fixture::GrantEnv;

const LIMITS: Limits = Limits {
    http: liberty_testkit::TEST_LIMITS,
    ..Limits::DEFAULT
};

fn scope() -> DatasetScope {
    DatasetScope {
        project: "p1".parse().unwrap(),
        dataset: "d1".parse().unwrap(),
    }
}

async fn identity(env: &GrantEnv, user: &Authenticated) -> ProjectIdentity {
    user.project_identity(&env.store, &scope().project)
        .await
        .unwrap()
        .unwrap()
}

async fn login(env: &GrantEnv, token: &str) -> Authenticated {
    PrincipalResolver::for_store(env.store.clone(), &LIMITS.auth)
        .authenticate(&Credentials::Bearer(token.to_owned()))
        .await
        .unwrap()
}

fn query(text: &str) -> ProjectQuery {
    ProjectQuery {
        text: text.to_owned(),
        params: serde_json::Map::new(),
        version: "v2025-02-19".parse().unwrap(),
        perspective: None,
    }
}

#[sqlx::test]
async fn project_reads_match_http_grants(pool: PgPoolOptions, connect: PgConnectOptions) {
    let docs = [
        r#"{"_id":"a","_type":"post","title":"Published"}"#,
        r#"{"_id":"drafts.a","_type":"post","title":"Draft"}"#,
        r#"{"_id":"hidden","_type":"secret","title":"Secret"}"#,
    ];
    let env = GrantEnv::new(pool, &connect, &docs).await;
    env.create_role(
        "posts-only",
        "Posts Only",
        r#"[{"filter":"_type == \"post\"","permissions":["read"]}]"#,
    )
    .await;
    let token = env.session_for("u-reader", "posts-only").await;
    let user = login(&env, &token).await;
    let reads = ProjectReads::new(env.store.clone(), &LIMITS).unwrap();
    for id in ["a", "hidden", "missing"] {
        let path = format!("/v2025-02-19/data/doc/d1/{id}");
        let (status, body) = env.get_json(&path, Some(&token)).await;
        assert_eq!(status, StatusCode::OK);
        let got = reads
            .document(identity(&env, &user).await, &scope(), &id.parse().unwrap())
            .await
            .unwrap();
        assert_eq!(got["documents"], body["documents"]);
        assert_eq!(got["omitted"], body["omitted"]);
    }
    for (perspective, expected) in [(None, "Published"), (Some("drafts"), "Draft")] {
        let mut input = query("[identity(), *[title != $skip].title]");
        input.params.insert("skip".to_owned(), json!("other"));
        input.perspective = perspective.map(str::to_owned);
        let got = reads
            .query(identity(&env, &user).await, &scope(), input)
            .await
            .unwrap();
        assert_eq!(got, json!(["u-reader", [expected]]));
    }
}

#[sqlx::test]
async fn project_reads_reject_mismatch_and_oversize(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let docs = [r#"{"_id":"a","_type":"post","title":"Published"}"#];
    let env = GrantEnv::new(pool, &connect, &docs).await;
    let token = env.session_for("u-reader", "viewer").await;
    let user = login(&env, &token).await;
    let mut limits = LIMITS;
    limits.mcp.max_result_bytes = 64;
    let reads = ProjectReads::new(env.store.clone(), &limits).unwrap();
    let other = DatasetScope {
        project: "p2".parse().unwrap(),
        ..scope()
    };
    let error = reads
        .query(identity(&env, &user).await, &other, query("1"))
        .await
        .unwrap_err();
    assert_eq!(error.status(), StatusCode::UNAUTHORIZED);
    let error = reads
        .document(identity(&env, &user).await, &other, &"a".parse().unwrap())
        .await
        .unwrap_err();
    assert_eq!(error.status(), StatusCode::UNAUTHORIZED);
    let error = reads
        .document(identity(&env, &user).await, &scope(), &"a".parse().unwrap())
        .await
        .unwrap_err();
    assert_eq!(error.status(), StatusCode::BAD_REQUEST);
    let mut fits = query("$payload");
    let payload = json!("\"".repeat(31));
    fits.params.insert("payload".to_owned(), payload.clone());
    let got = reads
        .query(identity(&env, &user).await, &scope(), fits)
        .await
        .unwrap();
    assert_eq!(got, payload);
    let mut input = query("$payload");
    input
        .params
        .insert("payload".to_owned(), json!("\"".repeat(32)));
    let error = reads
        .query(identity(&env, &user).await, &scope(), input)
        .await
        .unwrap_err();
    assert_eq!(error.status(), StatusCode::BAD_REQUEST);
}

#[sqlx::test]
async fn project_reads_validate_scope_and_input(pool: PgPoolOptions, connect: PgConnectOptions) {
    let env = GrantEnv::new(pool, &connect, &[]).await;
    let token = env.session_for("u-reader", "viewer").await;
    let user = login(&env, &token).await;
    let mut limits = LIMITS;
    limits.request.query_body_bytes = 64;
    let reads = ProjectReads::new(env.store.clone(), &limits).unwrap();
    let absent = DatasetScope {
        dataset: "absent".parse().unwrap(),
        ..scope()
    };
    let error = reads
        .query(identity(&env, &user).await, &absent, query("1"))
        .await
        .unwrap_err();
    assert_eq!(error.status(), StatusCode::NOT_FOUND);
    let mut input = query("1");
    input
        .params
        .insert("unused".to_owned(), json!("x".repeat(64)));
    let error = reads
        .query(identity(&env, &user).await, &scope(), input)
        .await
        .unwrap_err();
    assert_eq!(error.status(), StatusCode::BAD_REQUEST);
    let mut input = query("1");
    input.version = "v1".parse().unwrap();
    input.perspective = Some("drafts,published".to_owned());
    let error = reads
        .query(identity(&env, &user).await, &scope(), input)
        .await
        .unwrap_err();
    assert_eq!(error.status(), StatusCode::BAD_REQUEST);
    let got = reads
        .query(identity(&env, &user).await, &scope(), query("1"))
        .await
        .unwrap();
    assert_eq!(got, json!(1));
}

#[sqlx::test]
async fn project_reads_discard_enforces_pinned_revision_against_concurrent_edit(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    use liberty_core::Rev;
    use liberty_wire::actions::{Action as WireAction, DiscardAction};

    let docs = [r#"{"_id":"drafts.raced","_type":"post","title":"v1"}"#];
    let env = GrantEnv::new(pool, &connect, &docs).await;
    let editor_token = env.session_for("u-editor", "editor").await;
    let editor = login(&env, &editor_token).await;
    let reads = ProjectReads::new(env.store.clone(), &LIMITS).unwrap();

    let before = reads
        .document(
            identity(&env, &editor).await,
            &scope(),
            &"drafts.raced".parse().unwrap(),
        )
        .await
        .unwrap();
    let live_rev: Rev = before["documents"][0]["_rev"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();

    let discard = WireAction::Discard(DiscardAction {
        draft_id: Some("drafts.raced".parse().unwrap()),
        version_id: None,
        purge: None,
    });
    let stale: Rev = "stale-rev".parse().unwrap();
    let err = Box::pin(reads.action(
        identity(&env, &editor).await,
        &scope(),
        discard.clone(),
        "v2025-02-19".parse().unwrap(),
        false,
        Some(stale),
    ))
    .await
    .unwrap_err();
    assert_eq!(err.status(), StatusCode::CONFLICT);

    // Document survives intact after stale discard refusal.
    let still = reads
        .document(
            identity(&env, &editor).await,
            &scope(),
            &"drafts.raced".parse().unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(still["documents"][0]["title"], json!("v1"));

    // Matching pinned revision succeeds and deletes the draft.
    Box::pin(reads.action(
        identity(&env, &editor).await,
        &scope(),
        discard,
        "v2025-02-19".parse().unwrap(),
        false,
        Some(live_rev),
    ))
    .await
    .unwrap();
    let after = reads
        .document(
            identity(&env, &editor).await,
            &scope(),
            &"drafts.raced".parse().unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(after["documents"], json!([]));
}
