//! A dry run of an organization member change runs the change's checks in
//! a transaction it rolls back: the last administrator refuses a plan as
//! it refuses the change.

use liberty_manage::{Mode, Outcome};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{SEEDED, admin, lake, last_administrator, set_role, stored};
use crate::fake::{mcp, refused};

#[sqlx::test(migrations = false)]
async fn a_dry_run_that_demotes_the_last_organization_administrator_is_refused(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let plan = service
        .run(
            &mcp(&admin()),
            set_role("ann", "member"),
            Mode::DryRun,
            None,
        )
        .await
        .map(|outcome| assert!(matches!(outcome, Outcome::WouldApply(_))));
    refused(plan, last_administrator);
    assert_eq!(stored(&lake, "acme").await, SEEDED);
}
