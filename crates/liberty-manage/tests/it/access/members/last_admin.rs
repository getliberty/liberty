//! The last administrator under concurrent changes: two administrators
//! demoting or removing each other at once leave exactly one, never none
//! (the project row serializes member changes; `lock_member`). A disabled
//! administrator never counts.

use liberty_manage::Confirm;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{applied, join, lake, last_administrator, remove, set_role, stored};
use crate::fake::{add_user, disable_user, http, refused, robot};

#[sqlx::test(migrations = false)]
async fn concurrent_changes_never_remove_the_last_administrator(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    add_user(&lake, "dee", "dee@example.test").await;
    join(&lake, "p1", "dee", "administrator").await;
    // Two services: two pools, so the calls really run at once.
    let (one, two) = (lake.service(), lake.service());
    let admin = http(&robot("admin"));
    let confirm = Confirm::Typed("dee".to_owned());
    let (demoted, removed) = tokio::join!(
        applied(&one, &admin, set_role("ann", "viewer"), None),
        applied(&two, &admin, remove("dee"), Some(&confirm)),
    );
    let outcomes = [demoted.map(drop), removed];
    let refused: Vec<_> = outcomes.iter().filter_map(|o| o.as_ref().err()).collect();
    assert_eq!(refused.len(), 1, "exactly one runs: {outcomes:?}");
    assert!(last_administrator(refused[0]), "{outcomes:?}");
    let admins = stored(&lake, "p1")
        .await
        .into_iter()
        .filter(|row| row.ends_with(" administrator"))
        .count();
    assert_eq!(admins, 1);
}

/// A disabled account cannot sign in to repair the project, so it never
/// counts as its other administrator.
#[sqlx::test(migrations = false)]
async fn a_disabled_administrator_is_not_another_administrator(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    add_user(&lake, "dee", "dee@example.test").await;
    join(&lake, "p1", "dee", "administrator").await;
    disable_user(&lake, "dee").await;
    let service = lake.service();
    let demoted = applied(
        &service,
        &http(&robot("admin")),
        set_role("ann", "viewer"),
        None,
    )
    .await;
    refused(demoted, last_administrator);
    assert!(
        stored(&lake, "p1")
            .await
            .contains(&"ann administrator".to_owned())
    );
}
