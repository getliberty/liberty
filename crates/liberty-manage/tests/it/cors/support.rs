//! Inputs and readers shared by the `cors` tests.

use liberty_manage::ProjectRole;
use liberty_manage::cors::{Add, Delete, List};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

pub(super) use crate::fake::applied;
use crate::fake::{Lake, project_member};

pub(super) fn add(project: &str, origin: &str, allow_credentials: bool) -> Add {
    Add {
        project: project.parse().unwrap(),
        origin: origin.to_owned(),
        allow_credentials,
    }
}

pub(super) fn delete(project: &str, id: i64) -> Delete {
    Delete {
        project: project.parse().unwrap(),
        id: id.try_into().unwrap(),
    }
}

pub(super) fn list(project: &str) -> List {
    List {
        project: project.parse().unwrap(),
    }
}

/// `project`'s CORS generation: what every node's origin cache compares.
pub(super) async fn generation(lake: &Lake, project: &str) -> i64 {
    sqlx::query_scalar("SELECT cors_generation FROM projects WHERE project_id = $1")
        .bind(project)
        .fetch_one(lake.pool())
        .await
        .unwrap()
}

/// A store where robot `admin` administers `p1`.
pub(super) async fn lake(pool: PgPoolOptions, connect: PgConnectOptions) -> Lake {
    let admin = project_member("p1", &[ProjectRole::Administrator]);
    Lake::new(pool, connect, &[("admin", admin)]).await
}
