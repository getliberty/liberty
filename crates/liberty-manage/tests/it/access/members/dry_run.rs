//! A dry run of a member change runs the same checks as the change, in a
//! transaction it rolls back: the role ceiling and the last administrator
//! refuse a plan as they would refuse the change.

use liberty_manage::{CallContext, Error, Handler, Mode, Outcome, Result, Service};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{SEEDED, lake, last_administrator, remove, set_role, stored, user};
use crate::fake::{mcp, refused, robot};

/// Plans `command` as `ctx`; the refusal when the plan is refused.
async fn planned<C: Handler>(service: &Service, ctx: &CallContext, command: C) -> Result<()> {
    match service.run(ctx, command, Mode::DryRun, None).await? {
        Outcome::WouldApply(_) => Ok(()),
        Outcome::Applied(_) => panic!("a dry run applied"),
    }
}

#[sqlx::test(migrations = false)]
async fn a_dry_run_above_the_role_ceiling_is_refused(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let mixed = mcp(&user("mixed"));
    let above = planned(&service, &mixed, set_role("bob", "administrator")).await;
    refused(above, |error| {
        matches!(error, Error::AboveRoleCeiling { .. })
    });
    let removal = planned(&service, &mixed, remove("ann")).await;
    refused(removal, |error| {
        matches!(error, Error::AboveRoleCeiling { .. })
    });
    planned(&service, &mixed, set_role("bob", "viewer"))
        .await
        .unwrap();
    assert_eq!(stored(&lake, "p1").await, SEEDED);
}

#[sqlx::test(migrations = false)]
async fn a_dry_run_that_demotes_the_last_administrator_is_refused(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let admin = mcp(&robot("admin"));
    let demoted = planned(&service, &admin, set_role("ann", "viewer")).await;
    refused(demoted, last_administrator);
    let removed = planned(&service, &admin, remove("ann")).await;
    refused(removed, last_administrator);
    assert_eq!(stored(&lake, "p1").await, SEEDED);
    assert!(
        lake.log().await.committed.is_empty(),
        "a plan audits nothing"
    );
}
