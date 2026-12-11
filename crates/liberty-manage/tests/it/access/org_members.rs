//! Organization members (`org_member.*`) through the service pipeline over
//! a real store: the list (`list`), role changes (`set_role`), removals
//! (`remove`), the local operator's add (`add`), the last administrator
//! under concurrent changes (`last_admin`), dry runs (`dry_run`) and the
//! caller's authority changing while its call waits (`race`).

mod add;
mod dry_run;
mod last_admin;
mod list;
mod race;
mod remove;
mod set_role;

use liberty_manage::{Error, Memberships, OrganizationMembership, OrganizationRole, org_members};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::fake::{Lake, add_user, applied, organization_admin, robot};

/// A store where robot `admin` administers organization `acme`, robot
/// `member` is a plain member of it and robot `rival` administers `rival`.
/// Human members of `acme`: `ann` (administrator), `bob` (member); of
/// `rival`: `ray` (administrator). `cat` has an account and no role.
async fn lake(pool: PgPoolOptions, connect: PgConnectOptions) -> Lake {
    let plain = Memberships {
        organizations: vec![OrganizationMembership {
            organization: "acme".parse().unwrap(),
            roles: vec![OrganizationRole::Member],
        }],
        ..Memberships::default()
    };
    let members = [
        ("admin", organization_admin("acme")),
        ("member", plain),
        ("rival", organization_admin("rival")),
    ];
    let lake = Lake::new(pool, connect, &members).await;
    for id in ["ann", "bob", "cat", "ray"] {
        add_user(&lake, id, &format!("{id}@example.test")).await;
    }
    for (organization, user, role) in [
        ("acme", "ann", "administrator"),
        ("acme", "bob", "member"),
        ("rival", "ray", "administrator"),
    ] {
        join(&lake, organization, user, role).await;
    }
    lake
}

/// Makes `user` a member of `organization` with `role`.
async fn join(lake: &Lake, organization: &str, user: &str, role: &str) {
    sqlx::query(
        "INSERT INTO organization_memberships (organization_id, user_id, role_name)
         VALUES ($1, $2, $3)",
    )
    .bind(organization)
    .bind(user)
    .bind(role)
    .execute(lake.pool())
    .await
    .unwrap();
}

/// The members of `organization`, as `<user> <role>`.
async fn stored(lake: &Lake, organization: &str) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT user_id || ' ' || role_name FROM organization_memberships
         WHERE organization_id = $1 ORDER BY user_id",
    )
    .bind(organization)
    .fetch_all(lake.pool())
    .await
    .unwrap()
}

/// `acme` as seeded.
const SEEDED: [&str; 2] = ["ann administrator", "bob member"];

fn set_role(user: &str, role: &str) -> org_members::SetRole {
    org_members::SetRole {
        organization: "acme".parse().unwrap(),
        user: user.parse().unwrap(),
        role: role.to_owned(),
    }
}

fn remove(user: &str) -> org_members::Remove {
    org_members::Remove {
        organization: "acme".parse().unwrap(),
        user: user.parse().unwrap(),
    }
}

fn admin() -> liberty_manage::Principal {
    robot("admin")
}

/// The audit change of the one applied `command`, as JSON.
async fn change_of(lake: &Lake, command: &str) -> serde_json::Value {
    let log = lake.log().await;
    let rows: Vec<_> = log
        .committed
        .iter()
        .filter(|row| row.command == command)
        .collect();
    let [row] = rows.as_slice() else {
        panic!("one {command} row: {log:?}");
    };
    serde_json::from_str(row.change.as_deref().unwrap()).unwrap()
}

/// Whether `error` is the organization's last administrator's conflict.
fn last_administrator(error: &Error) -> bool {
    matches!(
        error,
        Error::Conflict(liberty_manage::Conflict::LastOrganizationAdministrator)
    )
}
