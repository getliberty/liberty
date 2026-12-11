//! Inputs and readers shared by the `tokens` tests.

use liberty_manage::tokens::{Create, Delete, List};
use liberty_manage::{Principal, ProjectRole};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

pub(super) use crate::fake::applied;
use crate::fake::{Lake, project_member, robot};

/// A token of `project` labelled `label` holding `roles`.
pub(super) fn create(project: &str, label: &str, roles: &[&str]) -> Create {
    let roles = roles.iter().map(|&role| role.to_owned()).collect();
    Create::new(project.parse().unwrap(), label, roles, None)
}

pub(super) fn delete(project: &str, robot: &str) -> Delete {
    Delete {
        project: project.parse().unwrap(),
        robot: robot.parse().unwrap(),
    }
}

pub(super) fn list(project: &str) -> List {
    List {
        project: project.parse().unwrap(),
        after: None,
        limit: None,
    }
}

pub(super) fn user(id: &str) -> Principal {
    Principal::User(id.parse().unwrap())
}

/// The robots stored, as `<project> <label> <roles>`, oldest first.
pub(super) async fn stored(lake: &Lake) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT r.managed_by_id || ' ' || r.label || ' ' ||
                COALESCE(array_to_string(m.role_names, ','), '-')
         FROM robots r
         LEFT JOIN robot_memberships m ON m.robot_id = r.robot_id
         ORDER BY r.created_at, r.robot_id",
    )
    .fetch_all(lake.pool())
    .await
    .unwrap()
}

/// Inserts robot `id` of `project` holding `role` there, with a digest of
/// `seed` bytes; returns its creation instant in Unix microseconds.
pub(super) async fn seeded(lake: &Lake, id: &str, project: &str, role: &str, seed: u8) -> i64 {
    let micros = sqlx::query_scalar(
        "INSERT INTO robots (robot_id, label, token_sha256, created_by,
                             managed_by_kind, managed_by_id)
         VALUES ($1, 'seeded', $2, 'seed', 'project', $3)
         RETURNING (EXTRACT(EPOCH FROM created_at) * 1000000)::bigint",
    )
    .bind(id)
    .bind(vec![seed; 32])
    .bind(project)
    .fetch_one(lake.pool())
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO robot_memberships (robot_id, resource_type, resource_id, role_names)
         VALUES ($1, 'project', $2, ARRAY[$3])",
    )
    .bind(id)
    .bind(project)
    .bind(role)
    .execute(lake.pool())
    .await
    .unwrap();
    micros
}

/// A store where robot `admin` administers `p1`, user `dev` is its
/// Developer, robot `viewer` views it and robot `editor` edits it.
pub(super) async fn lake(pool: PgPoolOptions, connect: PgConnectOptions) -> Lake {
    use ProjectRole::{Administrator, Developer, Editor, Viewer};
    let members = [
        (robot("admin"), project_member("p1", &[Administrator])),
        (user("dev"), project_member("p1", &[Developer])),
        (robot("viewer"), project_member("p1", &[Viewer])),
        (robot("editor"), project_member("p1", &[Editor])),
    ];
    Lake::with_principals(pool, connect, &members).await
}
