//! Approving a member's role request changes the membership through the
//! same guard as `member.set_role`: the approver's ceiling admits the
//! member's current role, and the project keeps a direct administrator. A
//! refusal changes nothing and leaves the request pending.
//! Human review: auth (privilege through approval).

use liberty_manage::access_requests::{AccessRequest, Approve, List, RequestKind, RequestStatus};
use liberty_manage::{
    Conflict, Error, Memberships, OrganizationMembership, OrganizationRole, Principal,
    ProjectMembership, ProjectRole, Service,
};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{ask, join, role_of, run};
use crate::fake::{Lake, add_user, http, mcp, project_member, refused, robot};

/// Robot `admin` administers `p1`; user `mixed` is a developer of `p1` and
/// administers organization `acme`: it holds the members grants, but its
/// role ceiling is below an administrator's.
async fn lake(pool: PgPoolOptions, connect: PgConnectOptions) -> Lake {
    let mixed = Memberships {
        projects: vec![ProjectMembership {
            project: "p1".parse().unwrap(),
            roles: vec![ProjectRole::Developer],
        }],
        organizations: vec![OrganizationMembership {
            organization: "acme".parse().unwrap(),
            roles: vec![OrganizationRole::Administrator],
        }],
        ..Memberships::default()
    };
    let members = [
        (
            robot("admin"),
            project_member("p1", &[ProjectRole::Administrator]),
        ),
        (Principal::User("mixed".parse().unwrap()), mixed),
    ];
    Lake::with_principals(pool, connect, &members).await
}

/// Administrator `ann` of `p1` asks for the `editor` role.
async fn administrator_asking(lake: &Lake, service: &Service) -> AccessRequest {
    let ann = http(&add_user(lake, "ann", "ann@example.test").await);
    join(lake, "p1", "ann", "administrator").await;
    ask(service, &ann, "p1", RequestKind::Role).await.unwrap()
}

fn approve(request: &AccessRequest, role: Option<&str>) -> Approve {
    Approve {
        project: request.project.clone(),
        request: request.id.clone(),
        role: role.map(str::to_owned),
    }
}

/// The status of every request to `p1`.
async fn statuses(service: &Service) -> Vec<RequestStatus> {
    let list = List {
        project: "p1".parse().unwrap(),
        after: None,
        limit: None,
    };
    let listed = run(service, &mcp(&robot("admin")), list).await.unwrap();
    listed.into_iter().map(|request| request.status).collect()
}

#[sqlx::test(migrations = false)]
async fn access_request_approval_never_demotes_the_last_administrator(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let asked = administrator_asking(&lake, &service).await;
    // The robot administrator is not a direct human member: ann is the last.
    let admin = mcp(&robot("admin"));
    let demoted = run(&service, &admin, approve(&asked, None)).await;
    refused(demoted, |e| {
        matches!(e, Error::Conflict(Conflict::LastAdministrator))
    });
    assert_eq!(
        role_of(&lake, "p1", "ann").await.as_deref(),
        Some("administrator"),
        "nothing changed"
    );
    assert_eq!(statuses(&service).await, [RequestStatus::Pending]);

    // With a second administrator the same approval applies.
    add_user(&lake, "dee", "dee@example.test").await;
    join(&lake, "p1", "dee", "administrator").await;
    let approved = run(&service, &admin, approve(&asked, None)).await.unwrap();
    assert_eq!(approved.status, RequestStatus::Accepted);
    assert_eq!(role_of(&lake, "p1", "ann").await.as_deref(), Some("editor"));
}

#[sqlx::test(migrations = false)]
async fn access_request_approval_is_bounded_by_the_members_current_role(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let asked = administrator_asking(&lake, &service).await;
    add_user(&lake, "dee", "dee@example.test").await;
    join(&lake, "p1", "dee", "administrator").await;
    // `viewer` is within mixed's ceiling; ann's current role is not.
    let mixed = mcp(&Principal::User("mixed".parse().unwrap()));
    let above = run(&service, &mixed, approve(&asked, Some("viewer"))).await;
    refused(
        above,
        |e| matches!(e, Error::AboveRoleCeiling { role } if role == "administrator"),
    );
    assert_eq!(
        role_of(&lake, "p1", "ann").await.as_deref(),
        Some("administrator"),
        "nothing changed"
    );
    assert_eq!(statuses(&service).await, [RequestStatus::Pending]);
}
