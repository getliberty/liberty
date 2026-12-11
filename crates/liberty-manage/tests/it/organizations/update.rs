//! Full command matrix for `org.update`.

use liberty_manage::{Error, Missing, Mode, Outcome, Requirement, TargetLevel, ValidationError};
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{apply_named, lake};
use crate::fake::{http, mcp, refused, robot};

#[sqlx::test(migrations = false)]
async fn org_update_matrix_and_rollback(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(pool, connect).await;
    let service = lake.service();

    refused(
        apply_named(
            &service,
            &http(&robot("acme-member")),
            "org.update",
            json!({"organization": "acme", "name": "Renamed"}),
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

    for (caller, org) in [
        ("rival-admin", "acme"),
        ("rival-admin", "missing-org"),
        ("p1-admin", "acme"),
    ] {
        refused(
            apply_named(
                &service,
                &http(&robot(caller)),
                "org.update",
                json!({"organization": org, "name": "Renamed"}),
                None,
            )
            .await,
            |error| {
                matches!(
                    error,
                    Error::NotFound(Missing::Target(TargetLevel::Organization))
                )
            },
        );
    }

    for (input, expected_field) in [
        (json!({"organization": "acme"}), "name"),
        (json!({"organization": "acme", "name": "   "}), "name"),
        (json!({"organization": "acme", "slug": "BAD!"}), "slug"),
    ] {
        let err = apply_named(
            &service,
            &http(&robot("acme-admin")),
            "org.update",
            input,
            None,
        )
        .await
        .unwrap_err();
        assert!(
            matches!(err, Error::Invalid(ValidationError::Field { field, .. }) if field == expected_field),
            "expected field {expected_field}, got {err:?}"
        );
    }

    let plan = service
        .run_named(
            &http(&robot("acme-admin")),
            "org.update",
            json!({"organization": "acme", "name": "Dry", "slug": "dry"}),
            Mode::DryRun,
            None,
        )
        .await
        .unwrap();
    assert!(matches!(plan, Outcome::WouldApply(_)));
    let current_name: String =
        sqlx::query_scalar("SELECT name FROM organizations WHERE organization_id = 'acme'")
            .fetch_one(lake.pool())
            .await
            .unwrap();
    assert_eq!(current_name, "Acme");

    let updated = apply_named(
        &service,
        &http(&robot("acme-admin")),
        "org.update",
        json!({"organization": "acme", "name": "  Acme Corp  ", "slug": "acme-corp"}),
        None,
    )
    .await
    .unwrap();
    assert_eq!(
        updated,
        json!({"id": "acme", "name": "Acme Corp", "slug": "acme-corp"})
    );

    refused(
        apply_named(
            &service,
            &http(&robot("rival-admin")),
            "org.update",
            json!({"organization": "rival", "slug": "acme-corp"}),
            None,
        )
        .await,
        |error| matches!(error, Error::Conflict(_)),
    );

    let cleared = apply_named(
        &service,
        &mcp(&robot("acme-admin")),
        "org.update",
        json!({"organization": "acme", "slug": null}),
        None,
    )
    .await
    .unwrap();
    assert_eq!(
        cleared,
        json!({"id": "acme", "name": "Acme Corp", "slug": null})
    );

    lake.fail_on("INSERT", "audit_events").await;
    refused(
        apply_named(
            &service,
            &http(&robot("acme-admin")),
            "org.update",
            json!({"organization": "acme", "name": "Rolled Back"}),
            None,
        )
        .await,
        |error| matches!(error, Error::Store(_)),
    );
    let stored_name: String =
        sqlx::query_scalar("SELECT name FROM organizations WHERE organization_id = 'acme'")
            .fetch_one(lake.pool())
            .await
            .unwrap();
    assert_eq!(stored_name, "Acme Corp");
}
