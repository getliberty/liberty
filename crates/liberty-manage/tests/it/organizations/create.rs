//! Full command matrix for `org.create`.

use liberty_manage::{Error, Mode, Outcome, Requirement, ValidationError};
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{alice, apply_named, lake};
use crate::fake::{http, mcp, operator, refused, robot};

#[sqlx::test(migrations = false)]
async fn org_create_matrix_and_rollback(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(pool, connect).await;
    let service = lake.service();

    for caller in [robot("acme-admin"), robot("acme-member"), robot("p1-admin")] {
        refused(
            apply_named(
                &service,
                &http(&caller),
                "org.create",
                json!({"name": "New Org"}),
                None,
            )
            .await,
            |error| {
                matches!(
                    error,
                    Error::Forbidden {
                        missing: Requirement::InstanceAdmin(_)
                    }
                )
            },
        );
    }

    for (input, expected_field) in [
        (json!({"name": "   "}), "name"),
        (json!({"name": "x".repeat(81)}), "name"),
        (json!({"name": "Valid", "slug": "Bad_Slug"}), "slug"),
        (json!({"name": "Valid", "slug": "-leading"}), "slug"),
        (json!({"name": "Valid", "slug": "trailing-"}), "slug"),
        (json!({"name": "Valid", "slug": "a--b"}), "slug"),
    ] {
        let err = apply_named(&service, &http(&alice()), "org.create", input, None)
            .await
            .unwrap_err();
        assert!(
            matches!(err, Error::Invalid(ValidationError::Field { field, .. }) if field == expected_field),
            "expected field {expected_field}, got {err:?}"
        );
    }

    let planned = service
        .run_named(
            &http(&alice()),
            "org.create",
            json!({"name": "Planned", "slug": "planned-org"}),
            Mode::DryRun,
            None,
        )
        .await
        .unwrap();
    assert!(matches!(planned, Outcome::WouldApply(_)));
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM organizations WHERE slug = 'planned-org'")
            .fetch_one(lake.pool())
            .await
            .unwrap();
    assert_eq!(count, 0);

    let created = apply_named(
        &service,
        &http(&alice()),
        "org.create",
        json!({"name": "  Studio North  ", "slug": "studio-north"}),
        None,
    )
    .await
    .unwrap();
    let org_id = created["id"].as_str().unwrap().to_owned();
    assert!(org_id.starts_with('o') && org_id.len() == 9, "{org_id}");
    assert_eq!(created["name"], "Studio North");
    assert_eq!(created["slug"], "studio-north");
    assert_eq!(created["creator"]["userId"], "alice");
    assert_eq!(created["creator"]["roleName"], "administrator");

    let member_role: Option<String> = sqlx::query_scalar(
        "SELECT role_name FROM organization_memberships WHERE organization_id = $1 AND user_id = 'alice'",
    )
    .bind(&org_id)
    .fetch_optional(lake.pool())
    .await
    .unwrap();
    assert_eq!(member_role.as_deref(), Some("administrator"));

    refused(
        apply_named(
            &service,
            &mcp(&robot("sys")),
            "org.create",
            json!({"name": "Duplicate", "slug": "studio-north"}),
            None,
        )
        .await,
        |error| matches!(error, Error::Conflict(_)),
    );

    let op_created = apply_named(
        &service,
        &operator(),
        "org.create",
        json!({"name": "Operator Org"}),
        None,
    )
    .await
    .unwrap();
    assert!(op_created["creator"].is_null(), "{op_created}");

    let log = lake.log().await;
    assert_eq!(log.committed.len(), 2, "{:?}", log.committed);
    assert_eq!(log.committed[0].command, "org.create");
    assert!(
        !log.committed[0]
            .change
            .as_deref()
            .unwrap()
            .contains("Studio North"),
        "free-text name must not enter audit log"
    );

    lake.fail_on("INSERT", "organization_memberships").await;
    let before: i64 = sqlx::query_scalar("SELECT count(*) FROM organizations")
        .fetch_one(lake.pool())
        .await
        .unwrap();
    refused(
        apply_named(
            &service,
            &http(&alice()),
            "org.create",
            json!({"name": "Doomed", "slug": "doomed-org"}),
            None,
        )
        .await,
        |error| matches!(error, Error::Store(_)),
    );
    let after: i64 = sqlx::query_scalar("SELECT count(*) FROM organizations")
        .fetch_one(lake.pool())
        .await
        .unwrap();
    assert_eq!(before, after);
}
