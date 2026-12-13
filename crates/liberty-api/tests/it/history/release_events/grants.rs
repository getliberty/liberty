//! History auth, grant filtering, and error handling for release activity events.

use http::StatusCode;
use liberty_core::{DatasetScope, ReleaseId};
use liberty_mutate::ReleaseAction;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::fixture::{BASE, commit_release};
use crate::grants_read::fixture::GrantEnv;
use crate::history::m5::{commit_muts, wait_sequenced};

#[sqlx::test]
async fn auth_grants_and_error_cases(pool: PgPoolOptions, connect: PgConnectOptions) {
    let env = GrantEnv::new(pool, &connect, &[]).await;
    let ds = env
        .store
        .dataset(&DatasetScope {
            project: "p1".parse().unwrap(),
            dataset: "d1".parse().unwrap(),
        })
        .await
        .unwrap();
    let db = PgPoolOptions::new()
        .max_connections(2)
        .connect_lazy_with(connect.clone());
    let rel: ReleaseId = "r2".parse().unwrap();

    commit_release(
        &env.store,
        &ds,
        "t1",
        "u1",
        ReleaseAction::Create {
            release: rel,
            metadata: None,
        },
    )
    .await;
    commit_muts(
        &env.store,
        &ds,
        "t2",
        "u1",
        r#"[
            {"create":{"_id":"versions.r2.pub-1","_type":"post","title":"Public"}},
            {"create":{"_id":"versions.r2.sec-1","_type":"secret","title":"Classified"}}
        ]"#,
    )
    .await;
    commit_muts(
        &env.store,
        &ds,
        "t3",
        "u1",
        r#"[{"delete":{"id":"versions.r2.sec-1"}}]"#,
    )
    .await;
    wait_sequenced(&db).await;

    let (status, body) = env.get_json(&format!("{BASE}/r2"), None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
    assert_eq!(body["error"]["type"], "unauthenticatedError");

    let stranger = env.stranger_session("u-stranger").await;
    let (status, body) = env.get_json(&format!("{BASE}/r2"), Some(&stranger)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");

    env.create_role(
        "post-history",
        "Post History",
        r#"[{"filter":"_type in [\"system.release\", \"post\"]","permissions":["read","history"]}]"#,
    )
    .await;
    let post_tok = env.session_for("u-post", "post-history").await;
    let (status, body) = env.get_json(&format!("{BASE}/r2"), Some(&post_tok)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let summary: Vec<(&str, Option<&str>)> = body["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (e["type"].as_str().unwrap(), e["documentId"].as_str()))
        .collect();
    assert_eq!(
        summary,
        vec![
            ("addDocumentToRelease", Some("pub-1")),
            ("createRelease", None),
        ],
        "restricted role must never see secret document events: {body}"
    );

    env.create_role(
        "no-release-history",
        "No Release History",
        r#"[{"filter":"_type == \"post\"","permissions":["read","history"]}]"#,
    )
    .await;
    let no_rel_tok = env.session_for("u-norel", "no-release-history").await;
    let (status, body) = env.get_json(&format!("{BASE}/r2"), Some(&no_rel_tok)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["events"].as_array().unwrap().len(), 0);
    assert_eq!(body["nextCursor"], "");

    let (status, body) = env
        .get_json(&format!("{BASE}/r-unknown"), Some(&env.admin_token))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["events"].as_array().unwrap().len(), 0);
    assert_eq!(body["nextCursor"], "");

    let (status, _) = env
        .get_json(
            "/v2025-02-19/data/history/missing-ds/events/releases/r2",
            Some(&env.admin_token),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, _) = env
        .get_json(&format!("{BASE}/bad..id"), Some(&env.admin_token))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, _) = env
        .get_json(
            &format!("{BASE}/r2?nextCursor=not-a-valid-cursor"),
            Some(&env.admin_token),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}
