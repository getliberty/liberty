//! `org_member.list`: an organization's members for its administrators;
//! a plain member is denied, a foreign or missing organization is not
//! found (the launch rules before the console offers it).

use liberty_manage::{
    Action, Error, Missing, Requirement, Resource, ResourcePermission, TargetLevel, org_members,
};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{admin, applied, lake};
use crate::fake::{mcp, refused, robot};

const READ: ResourcePermission = ResourcePermission {
    resource: Resource::OrganizationMembers,
    action: Action::Read,
};

fn list(organization: &str, after: Option<&str>, limit: Option<u8>) -> org_members::List {
    org_members::List {
        organization: organization.parse().unwrap(),
        after: after.map(|user| user.parse().unwrap()),
        limit: limit.map(|limit| limit.try_into().unwrap()),
    }
}

/// `<user> <role>` of each listed member.
fn shown(members: &[org_members::Listed]) -> Vec<String> {
    members
        .iter()
        .map(|member| format!("{} {}", member.user_id, member.role_name))
        .collect()
}

#[sqlx::test(migrations = false)]
async fn org_list_pages_the_members_in_user_order(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let ctx = mcp(&admin());
    let all = applied(&service, &ctx, list("acme", None, None), None).await;
    assert_eq!(shown(&all.unwrap()), ["ann administrator", "bob member"]);
    let first = applied(&service, &ctx, list("acme", None, Some(1)), None).await;
    assert_eq!(shown(&first.unwrap()), ["ann administrator"]);
    let rest = applied(&service, &ctx, list("acme", Some("ann"), Some(1)), None).await;
    assert_eq!(shown(&rest.unwrap()), ["bob member"]);
    let end = applied(&service, &ctx, list("acme", Some("bob"), None), None).await;
    assert_eq!(end.unwrap(), [], "an empty page ends the list");
    assert!(
        lake.log().await.committed.is_empty(),
        "a read audits nothing"
    );
}

#[sqlx::test(migrations = false)]
async fn org_list_by_a_plain_member_is_denied(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let denied = applied(
        &service,
        &mcp(&robot("member")),
        list("acme", None, None),
        None,
    )
    .await;
    refused(denied, |error| {
        matches!(
            error,
            Error::Forbidden {
                missing: Requirement::Grant(READ)
            }
        )
    });
}

#[sqlx::test(migrations = false)]
async fn org_list_of_a_foreign_or_missing_organization_is_not_found(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    for (caller, organization) in [("rival", "acme"), ("admin", "rival"), ("admin", "nowhere")] {
        let hidden = applied(
            &service,
            &mcp(&robot(caller)),
            list(organization, None, None),
            None,
        )
        .await;
        refused(hidden, |error| {
            matches!(
                error,
                Error::NotFound(Missing::Target(TargetLevel::Organization))
            )
        });
    }
}
