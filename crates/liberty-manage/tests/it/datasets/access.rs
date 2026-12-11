//! Who may change datasets: administrators and Developer users of the
//! project (decision `2026-12-16-developer-infrastructure-grants`); not
//! viewers, editors, nor Developer robots (capped at Editor). Another
//! tenant's project and a missing one answer alike.

use liberty_manage::datasets::{Removal, Visibility};
use liberty_manage::{Confirm, Error, Missing, Principal, ProjectRole, Requirement, TargetLevel};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{applied, create, delete, edit, stored};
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

#[sqlx::test(migrations = false)]
async fn only_dataset_managers_create_edit_and_delete(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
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
        let made = applied(&service, &ctx, create("p1", "x", Visibility::Public), None).await;
        refused(made, forbidden);
        let changed = applied(
            &service,
            &ctx,
            edit("p1", "production", Visibility::Private),
            None,
        )
        .await;
        refused(changed, forbidden);
        let gone = applied(&service, &ctx, delete("p1", "production"), None).await;
        refused(gone, forbidden);
    }
    assert_eq!(stored(&lake, "p1").await, ["production public"]);
    assert_eq!(lake.log().await.denied.len(), 9, "each refusal is audited");

    for (allowed, name) in [(user("dev-user"), "by-dev"), (robot("admin"), "by-admin")] {
        let ctx = mcp(&allowed);
        applied(
            &service,
            &ctx,
            create("p1", name, Visibility::Private),
            None,
        )
        .await
        .unwrap();
        applied(&service, &ctx, edit("p1", name, Visibility::Public), None)
            .await
            .unwrap();
        let typed = Confirm::Typed(name.to_owned());
        applied(&service, &ctx, delete("p1", name), Some(&typed))
            .await
            .unwrap();
    }
    assert_eq!(stored(&lake, "p1").await, ["production public"]);
    assert_eq!(lake.log().await.committed.len(), 6);
}

#[sqlx::test(migrations = false)]
async fn foreign_and_missing_projects_and_datasets_are_not_found(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let admin = http(&robot("admin"));
    // A dataset command names its dataset: outside the caller's scope, or
    // absent, the dataset is what is not found, whatever its project.
    let not_found = |error: &Error| {
        matches!(
            error,
            Error::NotFound(Missing::Target(TargetLevel::Dataset))
        )
    };
    for project in ["r1", "p2", "nosuch"] {
        let made = applied(
            &service,
            &admin,
            create(project, "x", Visibility::Public),
            None,
        )
        .await;
        refused(made, not_found);
        let changed = applied(
            &service,
            &admin,
            edit(project, "production", Visibility::Private),
            None,
        )
        .await;
        refused(changed, not_found);
        let gone = applied(&service, &admin, delete(project, "production"), None).await;
        refused(gone, not_found);
    }
    for project in ["p2", "r1"] {
        assert_eq!(
            stored(&lake, project).await,
            ["production public"],
            "{project}"
        );
    }
    let changed = applied(
        &service,
        &admin,
        edit("p1", "nosuch", Visibility::Private),
        None,
    )
    .await;
    refused(changed, not_found);
    // Without a confirmation (HTTP), a missing dataset of an admitted
    // project is already gone, as Sanity answers it; the CLI and MCP ask
    // about the row first and find none.
    let gone = applied(&service, &admin, delete("p1", "nosuch"), None).await;
    assert_eq!(gone.unwrap(), Removal::AlreadyAbsent);
    let asked = applied(
        &service,
        &mcp(&robot("admin")),
        delete("p1", "nosuch"),
        None,
    )
    .await;
    refused(asked, not_found);
}
