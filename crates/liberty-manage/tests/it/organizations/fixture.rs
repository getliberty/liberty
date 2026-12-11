//! Shared fixture helpers for `org.create`, `org.update`, `org.delete` tests.

use liberty_manage::{
    CallContext, Confirm, Error, Memberships, Mode, OrganizationMembership, OrganizationRole,
    Outcome, Principal, ProjectRole, Service,
};
use serde_json::Value;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::fake::{Lake, add_user, organization_admin, project_member, robot};

pub(super) fn alice() -> Principal {
    Principal::User("alice".parse().unwrap())
}

fn instance_admin() -> Memberships {
    Memberships {
        instance_admin: true,
        ..Memberships::default()
    }
}

fn org_member(organization: &str) -> Memberships {
    Memberships {
        organizations: vec![OrganizationMembership {
            organization: organization.parse().unwrap(),
            roles: vec![OrganizationRole::Member],
        }],
        ..Memberships::default()
    }
}

pub(super) async fn lake(pool: PgPoolOptions, connect: PgConnectOptions) -> Lake {
    let principals = [
        (alice(), instance_admin()),
        (robot("sys"), instance_admin()),
        (robot("acme-admin"), organization_admin("acme")),
        (robot("acme-member"), org_member("acme")),
        (robot("rival-admin"), organization_admin("rival")),
        (
            robot("p1-admin"),
            project_member("p1", &[ProjectRole::Administrator]),
        ),
    ];
    let lake = Lake::with_principals(pool, connect, &principals).await;
    add_user(&lake, "alice", "alice@example.test").await;
    lake
}

pub(super) async fn apply_named(
    service: &Service,
    ctx: &CallContext,
    name: &str,
    input: Value,
    confirm: Option<&Confirm>,
) -> Result<Value, Error> {
    match service
        .run_named(ctx, name, input, Mode::Apply, confirm)
        .await?
    {
        Outcome::Applied(value) => Ok(value),
        Outcome::WouldApply(event) => panic!("expected applied, got plan: {event:?}"),
    }
}
