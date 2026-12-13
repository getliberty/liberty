//! Security regression tests for M5-G2b senior audit blocker #4 and important
//! items #2 and #3:
//! - Existence & `_rev` oracle prevention (pre-plan write-grant checks)
//! - `PurgeScope` (`editHistory`) bypass prevention (`[delete(purge), create]`,
//!   missing-doc purge, ephemeral purge)
//! - `dryRun=true` permission probes across mutate, actions, and releases
//! - Scheduler authorization under disabled user, removed membership, and
//!   revoked/deleted custom role

use http::StatusCode;
use liberty_auth::RoleScheduledPublishAuthorizer;
use liberty_core::{DatasetScope, ProjectId, ReleaseLimits, UserId};
use liberty_store::run_release_scheduler_once;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::fixture::{ACTIONS_D1, MUTATE_D1, WriteGrantEnv, assert_insufficient_permissions};
use super::scheduler::{create_member, schedule_release, ts_offset};

#[sqlx::test]
async fn pre_plan_write_grants_close_existence_and_revision_oracles(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = WriteGrantEnv::new(
        pool,
        &connect,
        &[
            r#"{"_id":"pub-1","_type":"post","title":"Published"}"#,
            r#"{"_id":"drafts.pub-1","_type":"post","title":"Draft"}"#,
        ],
    )
    .await;
    let (status, body) = env
        .post(
            ACTIONS_D1,
            Some(&env.admin_token),
            &json!({"actions":[{"actionType":"sanity.action.release.create","releaseId":"r-exist"}]}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let contributor = env.session_for("u-contrib", "contributor").await;

    // Mutate probes: ALL must return 403 (never 409 RevisionMismatch/AlreadyExists or 200).
    for probe in [
        json!({"mutations":[{"patch":{"id":"pub-1","ifRevisionID":"wrong-rev","set":{"title":"x"}}}]}),
        json!({"mutations":[{"delete":{"id":"missing-pub"}}]}),
        json!({"mutations":[{"create":{"_id":"pub-1","_type":"post","title":"dup"}}]}),
    ] {
        let (status, resp) = env.post(MUTATE_D1, Some(&contributor), &probe).await;
        assert_insufficient_permissions(status, &resp);
    }

    // Actions & release probes: ALL must return 403 (never 409 UnlistedDraft/RevisionMismatch/InvalidTransition or 200).
    for probe in [
        json!({"actions":[{"actionType":"sanity.action.document.delete","publishedId":"pub-1","includeDrafts":[]}]}),
        json!({"actions":[{"actionType":"sanity.action.release.import","releaseId":"r-exist","ifExists":"ignore","document":{"_id":"_.releases.r-exist","_type":"system.release","name":"r-exist","state":"active","metadata":{"releaseType":"undecided"}}}]}),
        json!({"actions":[{"actionType":"sanity.action.release.edit","releaseId":"r-exist","ifRevisionID":"wrong-rev","patch":{"set":{"metadata":{"title":"x"}}}}]}),
        json!({"actions":[{"actionType":"sanity.action.release.unarchive","releaseId":"r-exist"}]}),
        json!({"dryRun":true,"actions":[{"actionType":"sanity.action.release.unarchive","releaseId":"r-exist"}]}),
    ] {
        let (status, resp) = env.post(ACTIONS_D1, Some(&contributor), &probe).await;
        assert_insufficient_permissions(status, &resp);
    }
}

#[sqlx::test]
async fn purge_edit_history_cannot_be_bypassed_by_recreate_or_missing_doc(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = WriteGrantEnv::new(
        pool,
        &connect,
        &[r#"{"_id":"doc-1","_type":"post","title":"Keep"}"#],
    )
    .await;
    // `editor` has `create` + `update` on `**`, but NO `editHistory`.
    let editor = env.session_for("u-edit", "editor").await;

    for bypass in [
        json!({"mutations":[
            {"delete":{"id":"doc-1","purge":true}},
            {"create":{"_id":"doc-1","_type":"post","title":"recreated"}}
        ]}),
        json!({"mutations":[{"delete":{"id":"missing-doc","purge":true}}]}),
        json!({"mutations":[
            {"create":{"_id":"ephemeral-1","_type":"post"}},
            {"delete":{"id":"ephemeral-1","purge":true}}
        ]}),
    ] {
        let (status, resp) = env.post(MUTATE_D1, Some(&editor), &bypass).await;
        assert_insufficient_permissions(status, &resp);
    }
    assert_eq!(env.doc_raw("d1", "doc-1").await["title"], json!("Keep"));
    assert_eq!(env.doc_raw("d1", "ephemeral-1").await, Value::Null);
}

#[sqlx::test]
async fn dry_run_enforces_write_grants_on_mutate_actions_and_releases(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = WriteGrantEnv::new(
        pool,
        &connect,
        &[r#"{"_id":"drafts.d-pub","_type":"post","title":"Draft"}"#],
    )
    .await;
    // Admin prepares a release with one version so release.publish dryRun can be tested.
    let (s, b) = env
        .post(
            ACTIONS_D1,
            Some(&env.admin_token),
            &json!({"actions":[{"actionType":"sanity.action.release.create","releaseId":"r-pub"}]}),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (s, b) = env
        .post(
            MUTATE_D1,
            Some(&env.admin_token),
            &json!({"mutations":[{"create":{"_id":"versions.r-pub.p-dry","_type":"post","title":"Rel"}}]}),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");

    let contributor = env.session_for("u-contrib", "contributor").await;
    let editor = env.session_for("u-edit", "editor").await;
    let mutate_dry = "/v2025-02-19/data/mutate/d1?returnIds=true&dryRun=true";

    // Mutate dryRun: denied for root, allowed for draft (without persisting).
    let (s, b) = env
        .post(
            mutate_dry,
            Some(&contributor),
            &json!({"mutations":[{"create":{"_id":"root-dry","_type":"post"}}]}),
        )
        .await;
    assert_insufficient_permissions(s, &b);
    let (s, b) = env
        .post(
            mutate_dry,
            Some(&contributor),
            &json!({"mutations":[{"create":{"_id":"drafts.d-dry","_type":"post"}}]}),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(env.doc_raw("d1", "drafts.d-dry").await, Value::Null);

    // Document publish, release create, and release publish dryRun (body field per WP §5.1).
    for (body, absent_id) in [
        (
            json!({"dryRun":true,"actions":[{"actionType":"sanity.action.document.publish","draftId":"drafts.d-pub","publishedId":"d-pub"}]}),
            "d-pub",
        ),
        (
            json!({"dryRun":true,"actions":[{"actionType":"sanity.action.release.create","releaseId":"r-dry"}]}),
            "_.releases.r-dry",
        ),
        (
            json!({"dryRun":true,"actions":[{"actionType":"sanity.action.release.publish","releaseId":"r-pub"}]}),
            "p-dry",
        ),
    ] {
        let (s, b) = env.post(ACTIONS_D1, Some(&contributor), &body).await;
        assert_insufficient_permissions(s, &b);
        let (s, b) = env.post(ACTIONS_D1, Some(&editor), &body).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert_eq!(env.doc_raw("d1", absent_id).await, Value::Null);
    }
}

#[sqlx::test]
async fn scheduled_publish_fails_for_disabled_unmembered_or_revoked_custom_role(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = WriteGrantEnv::new(pool, &connect, &[]).await;
    let project: ProjectId = "p1".parse().unwrap();
    let ds = env
        .store
        .dataset(&DatasetScope {
            project: project.clone(),
            dataset: "d1".parse().unwrap(),
        })
        .await
        .unwrap();

    env.create_role(
        "temp-publisher",
        "Temp Publisher",
        r#"[{"filter":"_id in path(\"**\")","permissions":["read","create","update"]}]"#,
    )
    .await;
    env.create_role(
        "mutable-publisher",
        "Mutable Publisher",
        r#"[{"filter":"_id in path(\"**\")","permissions":["read","create","update"]}]"#,
    )
    .await;

    // 1. User disabled (`disabled_at IS NOT NULL`).
    schedule_member_release(&env.store, &ds, "u-dis", "editor", "r-dis", "doc-dis").await;
    let u_dis: UserId = "u-dis".parse().unwrap();
    env.store.access().users().disable(&u_dis).await.unwrap();

    // 2. Membership removed.
    schedule_member_release(&env.store, &ds, "u-rem", "editor", "r-rem", "doc-rem").await;
    let u_rem: UserId = "u-rem".parse().unwrap();
    assert!(
        env.store
            .access()
            .memberships()
            .remove(&project, &u_rem)
            .await
            .unwrap()
    );

    // 3. Custom role deleted after membership removal.
    schedule_member_release(
        &env.store,
        &ds,
        "u-del",
        "temp-publisher",
        "r-del",
        "doc-del",
    )
    .await;
    let u_del: UserId = "u-del".parse().unwrap();
    env.store
        .access()
        .memberships()
        .remove(&project, &u_del)
        .await
        .unwrap();
    env.store
        .access()
        .roles()
        .delete_custom(&project, "temp-publisher")
        .await
        .unwrap();

    // 4. Custom role's write grants revoked in-place.
    schedule_member_release(
        &env.store,
        &ds,
        "u-rev",
        "mutable-publisher",
        "r-rev",
        "doc-rev",
    )
    .await;
    env.create_role(
        "mutable-publisher",
        "Mutable Publisher",
        r#"[{"filter":"_id in path(\"**\")","permissions":["read"]}]"#,
    )
    .await;

    let authz = RoleScheduledPublishAuthorizer::new(env.store.clone());
    let report =
        run_release_scheduler_once(&env.store, ReleaseLimits::DEFAULT, &authz, ts_offset(120))
            .await
            .unwrap();
    assert_eq!((report.claimed, report.published, report.failed), (4, 0, 4));
    for (rel, doc) in [
        ("_.releases.r-dis", "doc-dis"),
        ("_.releases.r-rem", "doc-rem"),
        ("_.releases.r-del", "doc-del"),
        ("_.releases.r-rev", "doc-rev"),
    ] {
        assert_eq!(env.doc_raw("d1", doc).await, Value::Null);
        assert!(
            env.doc_raw("d1", rel).await["error"]["message"]
                .as_str()
                .is_some_and(|m| !m.is_empty()),
            "expected recorded error on {rel}"
        );
    }
    let next =
        run_release_scheduler_once(&env.store, ReleaseLimits::DEFAULT, &authz, ts_offset(600))
            .await
            .unwrap();
    assert_eq!(next.claimed, 0);
}

async fn schedule_member_release(
    store: &liberty_store::Store,
    ds: &liberty_store::DatasetHandle,
    user: &str,
    role: &str,
    release: &str,
    doc: &str,
) {
    create_member(store, user, role).await;
    let body = format!(r#"[{{"create":{{"_id":"versions.{release}.{doc}","_type":"post"}}}}]"#);
    schedule_release(store, ds, release, user, &body).await;
}
