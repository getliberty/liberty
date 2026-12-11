//! The caller's authority while its call waits, one level up: an
//! organization member change locks the organization before it reads who
//! the caller is, so a demotion of the caller that commits while the call
//! waits is the one it sees (decision `2026-12-18-authorization-fixes`).
//! The memberships come from the store here.

use liberty_core::ManagementLimits;
use liberty_manage::{Error, Requirement, Service};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{SEEDED, join, lake, set_role, stored};
use crate::fake::{add_user, after_commit, applied, mcp, refused};

#[sqlx::test(migrations = false)]
async fn an_organization_administrator_demoted_while_its_call_waits_is_forbidden(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let dee = add_user(&lake, "dee", "dee@example.test").await;
    join(&lake, "acme", "dee", "administrator").await;
    let service = Service::for_store(&lake.store(), ManagementLimits::DEFAULT).unwrap();
    let mut held = lake.pool().begin().await.unwrap();
    for statement in [
        "SELECT 1 FROM organizations WHERE organization_id = 'acme' FOR NO KEY UPDATE",
        "UPDATE organization_memberships SET role_name = 'member'
         WHERE organization_id = 'acme' AND user_id = 'dee'",
    ] {
        sqlx::query(statement).execute(&mut *held).await.unwrap();
    }
    let ctx = mcp(&dee);
    let call = applied(&service, &ctx, set_role("bob", "administrator"), None);
    refused(after_commit(call, held).await, |error| {
        matches!(
            error,
            Error::Forbidden {
                missing: Requirement::Grant(_)
            }
        )
    });
    let mut expected = SEEDED.map(str::to_owned).to_vec();
    expected.push("dee member".to_owned());
    assert_eq!(stored(&lake, "acme").await, expected);
}
