//! Project members (`member.*`, task MU3) through the service pipeline
//! over a real store: changing a role (`set_role`), removing a member
//! (`remove`), the local operator's add (`add`), the last administrator
//! under concurrent changes (`last_admin`), the role ceiling (`ceiling`),
//! dry runs (`dry_run`) and the caller's authority changing while its call
//! waits (`race`).

mod add;
mod ceiling;
mod dry_run;
mod last_admin;
mod race;
mod remove;
mod set_role;

use liberty_manage::{
    Error, Memberships, OrganizationMembership, OrganizationRole, Principal, ProjectMembership,
    ProjectRole, members,
};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::fake::{Lake, add_user, applied, project_member, robot};

/// A user principal.
fn user(id: &str) -> Principal {
    Principal::User(id.parse().unwrap())
}

/// An organization administrator of `acme` who is also a developer of
/// `p1`: it holds the members grants without the administrator's.
fn developer_and_organization_admin() -> Memberships {
    Memberships {
        projects: vec![ProjectMembership {
            project: "p1".parse().unwrap(),
            roles: vec![ProjectRole::Developer],
        }],
        organizations: vec![OrganizationMembership {
            organization: "acme".parse().unwrap(),
            roles: vec![OrganizationRole::Administrator],
        }],
        ..Memberships::default()
    }
}

/// An organization administrator of `acme` who views `p1`.
fn viewer_and_organization_admin() -> Memberships {
    Memberships {
        projects: vec![ProjectMembership {
            project: "p1".parse().unwrap(),
            roles: vec![ProjectRole::Viewer],
        }],
        ..developer_and_organization_admin()
    }
}

/// A store where robot `admin` administers `p1` and `viewer` views it; user
/// `ann` administers `p1` (also in the store), user `mixed` is
/// [`developer_and_organization_admin`], `vic` is
/// [`viewer_and_organization_admin`] and `dev` is a Developer of `p1`. Direct members of `p1`: `ann`
/// (administrator), `bob` (editor), `cat` (viewer); robot `r-bot` holds a
/// robot membership of `p1`.
async fn lake(pool: PgPoolOptions, connect: PgConnectOptions) -> Lake {
    let members = [
        (
            robot("admin"),
            project_member("p1", &[ProjectRole::Administrator]),
        ),
        (
            robot("viewer"),
            project_member("p1", &[ProjectRole::Viewer]),
        ),
        (
            user("ann"),
            project_member("p1", &[ProjectRole::Administrator]),
        ),
        (user("mixed"), developer_and_organization_admin()),
        (user("vic"), viewer_and_organization_admin()),
        (user("dev"), project_member("p1", &[ProjectRole::Developer])),
    ];
    let lake = Lake::with_principals(pool, connect, &members).await;
    for (id, role) in [
        ("ann", "administrator"),
        ("bob", "editor"),
        ("cat", "viewer"),
    ] {
        add_user(&lake, id, &format!("{id}@example.test")).await;
        join(&lake, "p1", id, role).await;
    }
    for statement in [
        "INSERT INTO robots (robot_id, label, token_sha256, created_by, managed_by_kind, managed_by_id)
         VALUES ('r-bot', 'bot', sha256('r-bot'), 'seed', 'project', 'p1')",
        "INSERT INTO robot_memberships (robot_id, resource_type, resource_id, role_names)
         VALUES ('r-bot', 'project', 'p1', ARRAY['administrator'])",
    ] {
        sqlx::query(statement).execute(lake.pool()).await.unwrap();
    }
    lake
}

/// Makes `user` a direct member of `project` with `role`.
async fn join(lake: &Lake, project: &str, user: &str, role: &str) {
    sqlx::query("INSERT INTO memberships (project_id, user_id, role_name) VALUES ($1, $2, $3)")
        .bind(project)
        .bind(user)
        .bind(role)
        .execute(lake.pool())
        .await
        .unwrap();
}

/// The direct members of `project`, as `<user> <role>`.
async fn stored(lake: &Lake, project: &str) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT user_id || ' ' || role_name FROM memberships
         WHERE project_id = $1 ORDER BY user_id",
    )
    .bind(project)
    .fetch_all(lake.pool())
    .await
    .unwrap()
}

/// `p1` as seeded.
const SEEDED: [&str; 3] = ["ann administrator", "bob editor", "cat viewer"];

fn set_role(user: &str, role: &str) -> members::SetRole {
    members::SetRole {
        project: "p1".parse().unwrap(),
        user: user.parse().unwrap(),
        role: role.to_owned(),
    }
}

fn remove(user: &str) -> members::Remove {
    members::Remove {
        project: "p1".parse().unwrap(),
        user: user.parse().unwrap(),
    }
}

/// The audit change of the one applied `command`.
async fn change_of(lake: &Lake, command: &str) -> String {
    let log = lake.log().await;
    let rows: Vec<_> = log
        .committed
        .iter()
        .filter(|row| row.command == command)
        .collect();
    let [row] = rows.as_slice() else {
        panic!("one {command} row: {log:?}");
    };
    row.change.clone().unwrap()
}

/// Whether `error` is the last administrator's conflict.
fn last_administrator(error: &Error) -> bool {
    matches!(
        error,
        Error::Conflict(liberty_manage::Conflict::LastAdministrator)
    )
}
