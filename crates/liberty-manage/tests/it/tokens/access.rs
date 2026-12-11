//! Who may list, create and delete a project's tokens: administrators and
//! Developer users; not viewers or editors. A token never holds a role
//! above its creator's, nor is one deleted by a caller below it (the role
//! ceiling). Another tenant's project, a
//! missing one, a missing token and a token of another project all answer
//! alike: not found.

use liberty_manage::{Error, Missing, Requirement, TargetLevel};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::{applied, create, delete, lake, list, seeded, stored, user};
use crate::fake::{http, mcp, refused, robot};

#[sqlx::test(migrations = false)]
async fn only_project_managers_list_create_and_delete_tokens(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    seeded(&lake, "kept", "p1", "viewer", 1).await;
    let service = lake.service();
    let forbidden = |error: &Error| {
        matches!(
            error,
            Error::Forbidden {
                missing: Requirement::Grant(_)
            }
        )
    };
    for denied in [robot("viewer"), robot("editor")] {
        let ctx = http(&denied);
        refused(
            applied(&service, &ctx, create("p1", "x", &["viewer"]), None).await,
            forbidden,
        );
        refused(
            applied(&service, &ctx, delete("p1", "kept"), None).await,
            forbidden,
        );
        refused(applied(&service, &ctx, list("p1"), None).await, forbidden);
    }
    let log = lake.log().await;
    assert_eq!(log.denied.len(), 6, "each refusal is audited, reads too");
    assert_eq!(stored(&lake).await, ["p1 seeded viewer"]);

    for allowed in [user("dev"), robot("admin")] {
        let ctx = mcp(&allowed);
        let made = applied(&service, &ctx, create("p1", "ci", &["viewer"]), None)
            .await
            .unwrap();
        assert_eq!(
            applied(&service, &ctx, list("p1"), None)
                .await
                .unwrap()
                .len(),
            2
        );
        let id = made.robot.id.to_string();
        let confirm = liberty_manage::Confirm::Typed(id.clone());
        applied(&service, &ctx, delete("p1", &id), Some(&confirm))
            .await
            .unwrap();
    }
    assert_eq!(stored(&lake).await, ["p1 seeded viewer"]);
}

#[sqlx::test(migrations = false)]
async fn a_token_never_outranks_its_creator(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let developer = http(&user("dev"));
    let above = applied(
        &service,
        &developer,
        create("p1", "ci", &["administrator"]),
        None,
    )
    .await;
    refused(above, |error| {
        matches!(error, Error::AboveRoleCeiling { .. })
    });
    let mixed = create("p1", "ci", &["viewer", "administrator"]);
    let above = applied(&service, &developer, mixed, None).await;
    refused(above, |error| {
        matches!(error, Error::AboveRoleCeiling { .. })
    });
    assert!(stored(&lake).await.is_empty(), "nothing created");

    applied(&service, &developer, create("p1", "ci", &["editor"]), None)
        .await
        .unwrap();
    let admin = http(&robot("admin"));
    applied(
        &service,
        &admin,
        create("p1", "ops", &["administrator"]),
        None,
    )
    .await
    .unwrap();
    assert_eq!(
        stored(&lake).await,
        ["p1 ci editor", "p1 ops administrator"]
    );
}

#[sqlx::test(migrations = false)]
async fn foreign_and_missing_targets_answer_alike(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(pool, connect).await;
    seeded(&lake, "theirs", "p2", "viewer", 2).await;
    seeded(&lake, "rivals", "r1", "viewer", 3).await;
    let service = lake.service();
    let admin = http(&robot("admin"));
    let no_project = |error: &Error| {
        matches!(
            error,
            Error::NotFound(Missing::Target(TargetLevel::Project))
        )
    };
    for project in ["p2", "r1", "nope"] {
        refused(
            applied(&service, &admin, list(project), None).await,
            no_project,
        );
        let made = applied(&service, &admin, create(project, "x", &["viewer"]), None).await;
        refused(made, no_project);
        let gone = applied(&service, &admin, delete(project, "theirs"), None).await;
        refused(gone, no_project);
    }
    let no_robot = |error: &Error| matches!(error, Error::NotFound(Missing::Robot));
    for robot_id in ["theirs", "rivals", "missing"] {
        refused(
            applied(&service, &admin, delete("p1", robot_id), None).await,
            no_robot,
        );
    }
    assert_eq!(
        stored(&lake).await,
        ["p2 seeded viewer", "r1 seeded viewer"]
    );
}

/// Deleting a token is bounded like creating one: a caller may not delete
/// a token holding a role above its own.
#[sqlx::test(migrations = false)]
async fn developer_cannot_delete_an_administrator_token(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    seeded(&lake, "ops", "p1", "administrator", 4).await;
    seeded(&lake, "ci", "p1", "editor", 5).await;
    let service = lake.service();
    let developer = http(&user("dev"));
    for dry_run in [true, false] {
        let mode = if dry_run {
            liberty_manage::Mode::DryRun
        } else {
            liberty_manage::Mode::Apply
        };
        let above = service
            .run(&developer, delete("p1", "ops"), mode, None)
            .await;
        refused(above, |error| {
            matches!(error, Error::AboveRoleCeiling { .. })
        });
    }
    applied(&service, &developer, delete("p1", "ci"), None)
        .await
        .unwrap();
    assert_eq!(stored(&lake).await, ["p1 seeded administrator"]);
}
