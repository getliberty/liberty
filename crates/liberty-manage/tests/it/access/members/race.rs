//! The caller's authority while its call waits: a member change locks the
//! project before it reads who the caller is, so a change to the caller's
//! own membership that commits while the call waits is the one it sees
//! (decision `2026-12-18-authorization-fixes`). The memberships come from
//! the store here, not from the test's fixed ones.

use liberty_core::ManagementLimits;
use liberty_manage::datasets::{self, Visibility};
use liberty_manage::{Error, Missing, Requirement, Service, TargetLevel};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{SEEDED, join, lake, set_role, stored};
use crate::fake::{Lake, add_user, after_commit, applied, http, refused};

/// Runs `change` (SQL on `p1`'s members) in a transaction that holds the
/// project row as member commands do, while `dee` (an administrator of
/// `p1`) sets `bob`'s role; commits it once the call waits on the project.
async fn while_dee_waits(lake: &Lake, change: &'static str) -> liberty_manage::Result<()> {
    let dee = add_user(lake, "dee", "dee@example.test").await;
    join(lake, "p1", "dee", "administrator").await;
    let service = Service::for_store(&lake.store(), ManagementLimits::DEFAULT).unwrap();
    let mut held = lake.pool().begin().await.unwrap();
    sqlx::query("SELECT 1 FROM projects WHERE project_id = 'p1' FOR NO KEY UPDATE")
        .execute(&mut *held)
        .await
        .unwrap();
    sqlx::query(change).execute(&mut *held).await.unwrap();
    let ctx = http(&dee);
    let call = applied(&service, &ctx, set_role("bob", "viewer"), None);
    after_commit(call, held).await.map(drop)
}

#[sqlx::test(migrations = false)]
async fn an_administrator_demoted_while_its_call_waits_is_forbidden(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let demote = "UPDATE memberships SET role_name = 'viewer'
                  WHERE project_id = 'p1' AND user_id = 'dee'";
    refused(while_dee_waits(&lake, demote).await, |error| {
        matches!(
            error,
            Error::Forbidden {
                missing: Requirement::Grant(_)
            }
        )
    });
    let mut expected = SEEDED.map(str::to_owned).to_vec();
    expected.push("dee viewer".to_owned());
    assert_eq!(stored(&lake, "p1").await, expected);
}

/// Removed, the caller no longer sees the project: the answer a call made
/// after the removal gets.
#[sqlx::test(migrations = false)]
async fn an_administrator_removed_while_its_call_waits_no_longer_finds_the_project(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let removal = "DELETE FROM memberships WHERE project_id = 'p1' AND user_id = 'dee'";
    refused(while_dee_waits(&lake, removal).await, |error| {
        matches!(
            error,
            Error::NotFound(Missing::Target(TargetLevel::Project))
        )
    });
    assert_eq!(stored(&lake, "p1").await, SEEDED);
}

#[sqlx::test(migrations = false)]
async fn a_dataset_write_locks_the_project_and_sees_concurrent_demotion(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let dee = add_user(&lake, "dee", "dee@example.test").await;
    join(&lake, "p1", "dee", "administrator").await;
    let service = Service::for_store(&lake.store(), ManagementLimits::DEFAULT).unwrap();
    let mut held = lake.pool().begin().await.unwrap();
    sqlx::query("SELECT 1 FROM projects WHERE project_id = 'p1' FOR NO KEY UPDATE")
        .execute(&mut *held)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE memberships SET role_name = 'viewer' WHERE project_id = 'p1' AND user_id = 'dee'",
    )
    .execute(&mut *held)
    .await
    .unwrap();
    let ctx = http(&dee);
    let edit = datasets::Edit {
        project: "p1".parse().unwrap(),
        dataset: "production".parse().unwrap(),
        acl_mode: Some(Visibility::Private),
        description: None,
    };
    let call = applied(&service, &ctx, edit, None);
    let outcome = after_commit(call, held).await.map(drop);
    refused(outcome, |error| {
        matches!(
            error,
            Error::Forbidden {
                missing: Requirement::Grant(_)
            }
        )
    });
}

#[sqlx::test(migrations = false)]
async fn a_dataset_delete_locks_the_project_and_sees_concurrent_removal(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let dee = add_user(&lake, "dee", "dee@example.test").await;
    join(&lake, "p1", "dee", "administrator").await;
    let service = Service::for_store(&lake.store(), ManagementLimits::DEFAULT).unwrap();
    let mut held = lake.pool().begin().await.unwrap();
    sqlx::query("SELECT 1 FROM projects WHERE project_id = 'p1' FOR NO KEY UPDATE")
        .execute(&mut *held)
        .await
        .unwrap();
    sqlx::query("DELETE FROM memberships WHERE project_id = 'p1' AND user_id = 'dee'")
        .execute(&mut *held)
        .await
        .unwrap();
    let ctx = http(&dee);
    let delete = datasets::Delete {
        project: "p1".parse().unwrap(),
        dataset: "production".parse().unwrap(),
    };
    let call = applied(&service, &ctx, delete, None);
    let outcome = after_commit(call, held).await.map(drop);
    refused(outcome, |error| {
        matches!(
            error,
            Error::NotFound(Missing::Target(TargetLevel::Dataset))
        )
    });
}
