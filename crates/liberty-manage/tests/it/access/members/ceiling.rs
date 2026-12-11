//! The role ceiling of member changes: a role is assignable only when the
//! caller holds both its management grants and its document permissions
//! at the project (decision `2026-12-18-authorization-fixes`), and a
//! Developer invites and updates members below administrator but never
//! removes one (decision `2026-12-18-owner-decisions-resolved`, F2).

use liberty_manage::{Action, Error, Requirement, Resource, ResourcePermission};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{SEEDED, applied, join, lake, remove, set_role, stored, user};
use crate::fake::{add_user, mcp, refused};

const DELETE: ResourcePermission = ResourcePermission {
    resource: Resource::ProjectMembers,
    action: Action::Delete,
};

fn above_ceiling(error: &Error) -> bool {
    matches!(error, Error::AboveRoleCeiling { .. })
}

#[sqlx::test(migrations = false)]
async fn an_organization_administrator_viewing_a_project_cannot_make_itself_an_editor(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    add_user(&lake, "vic", "vic@example.test").await;
    join(&lake, "p1", "vic", "viewer").await;
    let service = lake.service();
    let vic = mcp(&user("vic"));
    refused(
        applied(&service, &vic, set_role("vic", "editor"), None).await,
        above_ceiling,
    );
    refused(
        applied(&service, &vic, set_role("cat", "editor"), None).await,
        above_ceiling,
    );
    // An editor edits documents the viewer cannot: no demoting it either.
    refused(
        applied(&service, &vic, set_role("bob", "viewer"), None).await,
        above_ceiling,
    );
    applied(&service, &vic, set_role("cat", "contributor"), None)
        .await
        .unwrap();
    assert_eq!(
        stored(&lake, "p1").await,
        [
            "ann administrator",
            "bob editor",
            "cat contributor",
            "vic viewer"
        ]
    );
}

#[sqlx::test(migrations = false)]
async fn a_developer_updates_members_below_administrator_and_removes_none(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let dev = mcp(&user("dev"));
    refused(
        applied(&service, &dev, set_role("bob", "administrator"), None).await,
        above_ceiling,
    );
    refused(
        applied(&service, &dev, set_role("ann", "viewer"), None).await,
        above_ceiling,
    );
    let confirm = liberty_manage::Confirm::Typed("cat".to_owned());
    refused(
        applied(&service, &dev, remove("cat"), Some(&confirm)).await,
        |error| {
            matches!(
                error,
                Error::Forbidden {
                    missing: Requirement::Grant(DELETE)
                }
            )
        },
    );
    assert_eq!(stored(&lake, "p1").await, SEEDED);
    applied(&service, &dev, set_role("cat", "developer"), None)
        .await
        .unwrap();
    assert_eq!(
        stored(&lake, "p1").await,
        ["ann administrator", "bob editor", "cat developer"]
    );
}
