//! Live-database tests for [`RoleScheduledPublishAuthorizer`] wired into
//! [`run_release_scheduler_once`] (M5 Task G2b, plan Q9, Review Focus #1).

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use liberty_auth::RoleScheduledPublishAuthorizer;
use liberty_core::{
    DatasetScope, EvaluationMemory, ProjectId, ReleaseLimits, Timestamp, UserId, api_version,
};
use liberty_mutate::{ArrayKeys, ReleaseAction};
use liberty_store::{
    Author, CommitBody, CommitMode, CommitRequest, DatasetHandle, MutationBatch, NewRole, NewUser,
    ReadAccess, ReleaseBatch, Store, WriteGrants, run_release_scheduler_once,
};
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::fixture::WriteGrantEnv;

pub(super) fn ts_offset(secs: i64) -> Timestamp {
    let now_us = i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_micros(),
    )
    .unwrap();
    Timestamp::from_micros(now_us + secs * 1_000_000).unwrap()
}

pub(super) async fn create_member(store: &Store, user_id: &str, role: &str) {
    let project: ProjectId = "p1".parse().unwrap();
    let uid: UserId = user_id.parse().unwrap();
    let email = format!("{user_id}@example.test");
    store
        .access()
        .users()
        .create(NewUser {
            id: &uid,
            email: &email,
            name: user_id,
            password_hash: None,
        })
        .await
        .unwrap();
    store
        .access()
        .memberships()
        .upsert(&project, &uid, role)
        .await
        .unwrap();
}

pub(super) async fn schedule_release(
    store: &Store,
    ds: &DatasetHandle,
    release: &str,
    scheduled_by: &str,
    versions: &str,
) {
    let commit = |txn: &str, body: CommitBody| CommitRequest {
        txn: txn.parse().unwrap(),
        author: Author::new(scheduled_by),
        body,
        mode: CommitMode::Commit,
        array_keys: ArrayKeys::AsSent,
        api_version: api_version!(2025, 2, 19),
        selection_memory: EvaluationMemory::DEFAULT,
        write_grants: WriteGrants::allow_all(),
        selection_access: ReadAccess::All,
    };
    store
        .commit(
            ds,
            commit(
                &format!("t-create-{release}"),
                CommitBody::Release(ReleaseBatch::new(vec![ReleaseAction::Create {
                    release: release.parse().unwrap(),
                    metadata: None,
                }])),
            ),
        )
        .await
        .unwrap();
    let liberty_value::Value::Array(items) = versions.parse().unwrap() else {
        panic!("expected JSON array");
    };
    store
        .commit(
            ds,
            commit(
                &format!("t-vers-{release}"),
                CommitBody::Mutations(MutationBatch::decode(items).unwrap()),
            ),
        )
        .await
        .unwrap();
    store
        .commit(
            ds,
            commit(
                &format!("t-sched-{release}"),
                CommitBody::Release(ReleaseBatch::new(vec![ReleaseAction::Schedule {
                    release: release.parse().unwrap(),
                    publish_at: ts_offset(60),
                }])),
            ),
        )
        .await
        .unwrap();
}

#[sqlx::test]
async fn scheduled_publish_fails_when_user_loses_role_or_publish_grant(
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

    // 1. Alice schedules `r-demoted` as `editor`, then is demoted to `viewer`.
    create_member(&env.store, "u-alice", "editor").await;
    schedule_release(
        &env.store,
        &ds,
        "r-demoted",
        "u-alice",
        r#"[{"create":{"_id":"versions.r-demoted.doc-a","_type":"post","title":"A"}}]"#,
    )
    .await;
    let alice_id: UserId = "u-alice".parse().unwrap();
    env.store
        .access()
        .memberships()
        .upsert(&project, &alice_id, "viewer")
        .await
        .unwrap();

    // 2. Bob schedules `r-contrib` as `editor`, then is demoted to `contributor`
    //    (still has draft/version write grants, CANNOT publish root `doc-b`!).
    create_member(&env.store, "u-bob", "editor").await;
    schedule_release(
        &env.store,
        &ds,
        "r-contrib",
        "u-bob",
        r#"[{"create":{"_id":"versions.r-contrib.doc-b","_type":"post","title":"B"}}]"#,
    )
    .await;
    let bob_id: UserId = "u-bob".parse().unwrap();
    env.store
        .access()
        .memberships()
        .upsert(&project, &bob_id, "contributor")
        .await
        .unwrap();

    // 3. Carol keeps `editor` and schedules `r-ok`: MUST succeed.
    create_member(&env.store, "u-carol", "editor").await;
    schedule_release(
        &env.store,
        &ds,
        "r-ok",
        "u-carol",
        r#"[{"create":{"_id":"versions.r-ok.doc-c","_type":"post","title":"C"}}]"#,
    )
    .await;

    let authz = RoleScheduledPublishAuthorizer::new(env.store.clone());
    let report =
        run_release_scheduler_once(&env.store, ReleaseLimits::DEFAULT, &authz, ts_offset(120))
            .await
            .unwrap();
    assert_eq!(report.claimed, 3);
    assert_eq!(report.published, 1);
    assert_eq!(report.failed, 2);

    // Carol's release published; Alice's and Bob's did NOT publish and carry error.message.
    assert_eq!(env.doc_raw("d1", "doc-c").await["title"], json!("C"));
    assert_eq!(env.doc_raw("d1", "doc-a").await, Value::Null);
    assert_eq!(env.doc_raw("d1", "doc-b").await, Value::Null);
    assert!(
        env.doc_raw("d1", "_.releases.r-demoted").await["error"]["message"]
            .as_str()
            .is_some_and(|m| m.contains("viewer")),
        "expected viewer denial recorded on r-demoted"
    );
    assert!(
        env.doc_raw("d1", "_.releases.r-contrib").await["error"]["message"]
            .as_str()
            .is_some_and(|m| m.contains("Insufficient permissions")),
        "expected per-document publish denial recorded on r-contrib"
    );

    // Both denied schedules are parked terminally (next tick claims 0).
    let report2 =
        run_release_scheduler_once(&env.store, ReleaseLimits::DEFAULT, &authz, ts_offset(600))
            .await
            .unwrap();
    assert_eq!(report2.claimed, 0);
}

#[sqlx::test]
async fn scheduled_publish_enforces_custom_role_per_version_grants(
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

    env.store
        .access()
        .roles()
        .upsert_custom(NewRole {
            project: &project,
            name: "article-publisher",
            title: "Article Publisher",
            description: "",
            grants_json: r#"[{"filter":"_type == \"article\" || _id in path(\"_.releases.**\") || _id in path(\"versions.**\")","permissions":["read","create","update"]}]"#,
        })
        .await
        .unwrap();
    create_member(&env.store, "u-pub", "article-publisher").await;

    // Release with one `article` and one `secret`: MUST fail atomically on `secret`.
    schedule_release(
        &env.store,
        &ds,
        "r-mixed",
        "u-pub",
        r#"[
            {"create":{"_id":"versions.r-mixed.art-1","_type":"article","title":"ok"}},
            {"create":{"_id":"versions.r-mixed.sec-1","_type":"secret","title":"nope"}}
        ]"#,
    )
    .await;

    let authz = RoleScheduledPublishAuthorizer::new(env.store.clone());
    let limits = ReleaseLimits {
        claim_ttl: Duration::from_secs(60),
        ..ReleaseLimits::DEFAULT
    };
    let report = run_release_scheduler_once(&env.store, limits, &authz, ts_offset(120))
        .await
        .unwrap();
    assert_eq!((report.claimed, report.published, report.failed), (1, 0, 1));
    assert_eq!(env.doc_raw("d1", "art-1").await, Value::Null);
    assert_eq!(env.doc_raw("d1", "sec-1").await, Value::Null);
    assert!(
        env.doc_raw("d1", "_.releases.r-mixed").await["error"]["message"]
            .as_str()
            .is_some_and(|m| m.contains("sec-1")),
        "expected sec-1 denial recorded on r-mixed"
    );
}
