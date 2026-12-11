//! Full command matrix for `project.delete`, including live/purging dataset
//! refusals and stale confirmation.

use liberty_manage::{Confirm, Error, Missing, Mode, Outcome, Requirement, TargetLevel};
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::update::{apply_named, lake};
use crate::fake::{http, mcp, operator, refused, robot};

#[sqlx::test(migrations = false)]
async fn project_delete_matrix_safety_and_stale_confirmation(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();

    for caller in ["p1-dev", "p1-editor", "acme-admin"] {
        refused(
            apply_named(
                &service,
                &http(&robot(caller)),
                "project.delete",
                json!({"project": "p1"}),
                None,
            )
            .await,
            |error| {
                matches!(
                    error,
                    Error::Forbidden {
                        missing: Requirement::Grant(_)
                    }
                )
            },
        );
    }

    for (caller, project) in [
        ("rival-admin", "p1"),
        ("p1-admin", "r1"),
        ("p1-admin", "nope"),
    ] {
        refused(
            apply_named(
                &service,
                &http(&robot(caller)),
                "project.delete",
                json!({"project": project}),
                None,
            )
            .await,
            |error| {
                matches!(
                    error,
                    Error::NotFound(Missing::Target(TargetLevel::Project))
                )
            },
        );
    }

    for mode in [Mode::DryRun, Mode::Apply] {
        refused(
            service
                .run_named(
                    &http(&robot("p1-admin")),
                    "project.delete",
                    json!({"project": "p1"}),
                    mode,
                    None,
                )
                .await,
            |error| matches!(error, Error::Conflict(_)),
        );
    }

    sqlx::query("UPDATE datasets SET deleted_at = now() WHERE project_id = 'p1'")
        .execute(lake.pool())
        .await
        .unwrap();
    refused(
        apply_named(
            &service,
            &http(&robot("p1-admin")),
            "project.delete",
            json!({"project": "p1"}),
            None,
        )
        .await,
        |error| matches!(error, Error::Conflict(_)),
    );

    sqlx::query("DELETE FROM datasets WHERE project_id = 'p1'")
        .execute(lake.pool())
        .await
        .unwrap();

    let dry = service
        .run_named(
            &mcp(&robot("p1-admin")),
            "project.delete",
            json!({"project": "p1"}),
            Mode::DryRun,
            None,
        )
        .await
        .unwrap();
    assert!(matches!(dry, Outcome::WouldApply(_)));

    let question = match service
        .run_named(
            &mcp(&robot("p1-admin")),
            "project.delete",
            json!({"project": "p1"}),
            Mode::Apply,
            None,
        )
        .await
    {
        Err(Error::ConfirmationRequired(q)) => q,
        other => panic!("expected ConfirmationRequired, got {other:?}"),
    };
    assert_eq!(question.subject.to_string(), "p1");
    let stale = Confirm::Answered(question.answered());

    sqlx::query("DELETE FROM projects WHERE project_id = 'p1'")
        .execute(lake.pool())
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO projects (project_id, organization_id, display_name, created_at)
         VALUES ('p1', 'acme', 'P1 Recreated', now() + interval '1 second')",
    )
    .execute(lake.pool())
    .await
    .unwrap();
    refused(
        apply_named(
            &service,
            &mcp(&robot("p1-admin")),
            "project.delete",
            json!({"project": "p1"}),
            Some(&stale),
        )
        .await,
        |error| matches!(error, Error::ConfirmationStale { .. }),
    );

    let fresh = match service
        .run_named(
            &operator(),
            "project.delete",
            json!({"project": "p1"}),
            Mode::Apply,
            None,
        )
        .await
    {
        Err(Error::ConfirmationRequired(q)) => Confirm::Answered(q.answered()),
        other => panic!("expected ConfirmationRequired, got {other:?}"),
    };
    apply_named(
        &service,
        &operator(),
        "project.delete",
        json!({"project": "p1"}),
        Some(&fresh),
    )
    .await
    .unwrap();

    let exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM projects WHERE project_id = 'p1')")
            .fetch_one(lake.pool())
            .await
            .unwrap();
    assert!(!exists);
    let log = lake.log().await;
    assert_eq!(log.committed.len(), 1);
    assert_eq!(log.committed[0].command, "project.delete");
    assert_eq!(log.committed[0].target, "p1");
}
