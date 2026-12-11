//! Who may see and change a project's CORS origins: administrators and
//! Developer users (decision `2026-12-16-developer-infrastructure-grants`);
//! not viewers, editors, nor Developer robots (capped at Editor). Another
//! tenant's project and a missing one answer alike, and so does an origin
//! of another project.

use liberty_manage::{Confirm, Error, Missing, Principal, ProjectRole, Requirement, TargetLevel};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::{add, applied, delete, list};
use crate::fake::{Lake, http, mcp, project_member, refused, robot};

fn user(id: &str) -> Principal {
    Principal::User(id.parse().unwrap())
}

async fn lake(pool: PgPoolOptions, connect: PgConnectOptions) -> Lake {
    use ProjectRole::{Administrator, Developer, Editor, Viewer};
    let members = [
        (robot("admin"), project_member("p1", &[Administrator])),
        (robot("viewer"), project_member("p1", &[Viewer])),
        (robot("editor"), project_member("p1", &[Editor])),
        (robot("dev-robot"), project_member("p1", &[Developer])),
        (user("dev-user"), project_member("p1", &[Developer])),
    ];
    Lake::with_principals(pool, connect, &members).await
}

/// The id of a fresh origin of `project`, added by the store directly.
async fn seeded(lake: &Lake, project: &str, origin: &str) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO cors_origins (project_id, origin, allow_credentials)
         VALUES ($1, $2, true) RETURNING cors_id",
    )
    .bind(project)
    .bind(origin)
    .fetch_one(lake.pool())
    .await
    .unwrap()
}

#[sqlx::test(migrations = false)]
async fn only_project_managers_list_add_and_delete_origins(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let id = seeded(&lake, "p1", "https://kept.example").await;
    let service = lake.service();
    let forbidden = |error: &Error| {
        matches!(
            error,
            Error::Forbidden {
                missing: Requirement::Grant(_)
            }
        )
    };
    for denied in [robot("viewer"), robot("editor"), robot("dev-robot")] {
        let ctx = http(&denied);
        let made = applied(&service, &ctx, add("p1", "https://x.example", false), None).await;
        refused(made, forbidden);
        let gone = applied(&service, &ctx, delete("p1", id), None).await;
        refused(gone, forbidden);
        refused(applied(&service, &ctx, list("p1"), None).await, forbidden);
    }
    let log = lake.log().await;
    assert_eq!(log.origins, ["p1 https://kept.example"]);
    assert_eq!(log.denied.len(), 9, "each refusal is audited, reads too");

    for (allowed, origin) in [
        (user("dev-user"), "https://dev.example"),
        (robot("admin"), "https://admin.example"),
    ] {
        let ctx = mcp(&allowed);
        let made = applied(&service, &ctx, add("p1", origin, true), None)
            .await
            .unwrap();
        let id = made.id.into_inner();
        assert_eq!(
            applied(&service, &ctx, list("p1"), None)
                .await
                .unwrap()
                .len(),
            2
        );
        let typed = Confirm::Typed(id.to_string());
        applied(&service, &ctx, delete("p1", id), Some(&typed))
            .await
            .unwrap();
    }
    let log = lake.log().await;
    assert_eq!(log.origins, ["p1 https://kept.example"]);
    assert_eq!(log.committed.len(), 4);
}

#[sqlx::test(migrations = false)]
async fn foreign_and_missing_projects_and_origins_are_not_found(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let theirs = seeded(&lake, "r1", "https://rival.example").await;
    let sibling = seeded(&lake, "p2", "https://sibling.example").await;
    let service = lake.service();
    let admin = http(&robot("admin"));
    let no_project = |error: &Error| {
        matches!(
            error,
            Error::NotFound(Missing::Target(TargetLevel::Project))
        )
    };
    for project in ["r1", "p2", "nosuch"] {
        let made = applied(
            &service,
            &admin,
            add(project, "https://x.example", false),
            None,
        )
        .await;
        refused(made, no_project);
        refused(
            applied(&service, &admin, list(project), None).await,
            no_project,
        );
        let gone = applied(&service, &admin, delete(project, theirs), None).await;
        refused(gone, no_project);
    }
    // The caller's own project, naming another project's origin, or none.
    let no_origin = |error: &Error| matches!(error, Error::NotFound(Missing::CorsOrigin));
    for id in [theirs, sibling, i64::MAX] {
        refused(
            applied(&service, &admin, delete("p1", id), None).await,
            no_origin,
        );
        let asked = applied(&service, &mcp(&robot("admin")), delete("p1", id), None).await;
        refused(asked, no_origin);
    }
    assert_eq!(Error::NotFound(Missing::CorsOrigin).http_status(), 404);
    let log = lake.log().await;
    assert_eq!(
        log.origins,
        ["p2 https://sibling.example", "r1 https://rival.example"],
        "nothing outside the caller's project changed"
    );
    assert_eq!(log.committed, []);
}
