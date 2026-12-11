//! The organization's last administrator under concurrent changes: two
//! administrators demoting or removing each other at once leave exactly
//! one, never none (the organization row serializes member changes, as the
//! project row does for project members). A disabled administrator never
//! counts.

use liberty_manage::Confirm;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{admin, applied, join, lake, last_administrator, remove, set_role, stored};
use crate::fake::{disable_user, mcp, operator, refused};

#[sqlx::test(migrations = false)]
async fn concurrent_changes_never_remove_the_last_organization_administrator(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    join(&lake, "acme", "cat", "administrator").await;
    // Two services: two pools, so the calls really run at once.
    let (one, two) = (lake.service(), lake.service());
    let confirm = Confirm::Typed("cat".to_owned());
    let (admin, operator) = (mcp(&admin()), operator());
    let (demoted, removed) = tokio::join!(
        applied(&one, &admin, set_role("ann", "member"), None),
        applied(&two, &operator, remove("cat"), Some(&confirm)),
    );
    let outcomes = [demoted.map(drop), removed];
    let refused: Vec<_> = outcomes.iter().filter_map(|o| o.as_ref().err()).collect();
    assert_eq!(refused.len(), 1, "exactly one runs: {outcomes:?}");
    assert!(last_administrator(refused[0]), "{outcomes:?}");
    let admins = stored(&lake, "acme")
        .await
        .into_iter()
        .filter(|row| row.ends_with(" administrator"))
        .count();
    assert_eq!(admins, 1);
}

/// A disabled account cannot sign in to repair the organization, so it
/// never counts as its other administrator.
#[sqlx::test(migrations = false)]
async fn a_disabled_organization_administrator_is_not_another_administrator(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    join(&lake, "acme", "cat", "administrator").await;
    disable_user(&lake, "cat").await;
    let service = lake.service();
    let demoted = applied(&service, &mcp(&admin()), set_role("ann", "member"), None).await;
    refused(demoted, last_administrator);
    assert!(
        stored(&lake, "acme")
            .await
            .contains(&"ann administrator".to_owned())
    );
}
