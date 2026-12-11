//! Full command matrix for `project.update`, including robot ceiling check,
//! validation, dry run, audit redaction, and rollback.

use liberty_manage::{
    CallContext, Confirm, Error, Missing, Mode, Outcome, Principal, ProjectRole, Requirement,
    Service, TargetLevel, ValidationError,
};
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::fake::{Lake, add_user, http, mcp, organization_admin, project_member, refused, robot};

pub(super) fn dev_user() -> Principal {
    Principal::User("dev-user".parse().unwrap())
}

pub(super) async fn lake(pool: PgPoolOptions, connect: PgConnectOptions) -> Lake {
    let principals = [
        (
            robot("p1-admin"),
            project_member("p1", &[ProjectRole::Administrator]),
        ),
        (dev_user(), project_member("p1", &[ProjectRole::Developer])),
        (
            robot("p1-dev"),
            project_member("p1", &[ProjectRole::Developer]),
        ),
        (
            robot("p1-editor"),
            project_member("p1", &[ProjectRole::Editor]),
        ),
        (robot("acme-admin"), organization_admin("acme")),
        (robot("rival-admin"), organization_admin("rival")),
    ];
    let lake = Lake::with_principals(pool, connect, &principals).await;
    add_user(&lake, "dev-user", "dev@example.test").await;
    lake
}

pub(super) async fn apply_named(
    service: &Service,
    ctx: &CallContext,
    name: &str,
    input: Value,
    confirm: Option<&Confirm>,
) -> Result<Value, Error> {
    match service
        .run_named(ctx, name, input, Mode::Apply, confirm)
        .await?
    {
        Outcome::Applied(value) => Ok(value),
        Outcome::WouldApply(event) => panic!("expected applied, got plan: {event:?}"),
    }
}

#[sqlx::test(migrations = false)]
async fn project_update_matrix_and_rollback(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(pool, connect).await;
    let service = lake.service();

    for caller in ["p1-editor", "p1-dev", "acme-admin"] {
        refused(
            apply_named(
                &service,
                &http(&robot(caller)),
                "project.update",
                json!({"project": "p1", "display_name": "New Name"}),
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
                "project.update",
                json!({"project": project, "display_name": "New Name"}),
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

    for bad in ["", "   ", &"x".repeat(81)] {
        refused(
            apply_named(
                &service,
                &http(&robot("p1-admin")),
                "project.update",
                json!({"project": "p1", "display_name": bad}),
                None,
            )
            .await,
            |error| {
                matches!(
                    error,
                    Error::Invalid(ValidationError::Field {
                        field: "display_name",
                        ..
                    })
                )
            },
        );
    }

    let dry = service
        .run_named(
            &http(&dev_user()),
            "project.update",
            json!({"project": "p1", "display_name": "Dry Name"}),
            Mode::DryRun,
            None,
        )
        .await
        .unwrap();
    assert!(matches!(dry, Outcome::WouldApply(_)));
    let stored: String =
        sqlx::query_scalar("SELECT display_name FROM projects WHERE project_id = 'p1'")
            .fetch_one(lake.pool())
            .await
            .unwrap();
    assert_eq!(stored, "P1");

    let updated = apply_named(
        &service,
        &mcp(&dev_user()),
        "project.update",
        json!({"project": "p1", "display_name": "  Renamed Project  "}),
        None,
    )
    .await
    .unwrap();
    assert_eq!(
        updated,
        json!({
            "id": "p1",
            "organizationId": "acme",
            "displayName": "Renamed Project",
            "contentMcpPolicy": "drafts",
        })
    );
    let log = lake.log().await;
    assert_eq!(log.committed.len(), 1);
    assert_eq!(log.committed[0].command, "project.update");
    assert!(
        !log.committed[0]
            .change
            .as_deref()
            .unwrap()
            .contains("Renamed Project"),
        "free-text display_name must not enter audit log"
    );

    lake.fail_on("INSERT", "audit_events").await;
    refused(
        apply_named(
            &service,
            &http(&robot("p1-admin")),
            "project.update",
            json!({"project": "p1", "display_name": "Rolled Back"}),
            None,
        )
        .await,
        |error| matches!(error, Error::Store(_)),
    );
    let stored: String =
        sqlx::query_scalar("SELECT display_name FROM projects WHERE project_id = 'p1'")
            .fetch_one(lake.pool())
            .await
            .unwrap();
    assert_eq!(stored, "Renamed Project");
}
