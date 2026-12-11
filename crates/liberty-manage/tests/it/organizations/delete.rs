//! Full command matrix for `org.delete`, including default-organization
//! refusal, non-empty refusal, and stale confirmation.

use liberty_manage::{Confirm, Error, Missing, Mode, Outcome, Requirement, TargetLevel};
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{apply_named, lake};
use crate::fake::{http, operator, refused, robot};

#[sqlx::test(migrations = false)]
async fn org_delete_matrix_safety_and_stale_confirmation(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();

    refused(
        apply_named(
            &service,
            &http(&robot("acme-member")),
            "org.delete",
            json!({"organization": "acme"}),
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
                "org.delete",
                json!({"organization": org}),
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

    for mode in [Mode::DryRun, Mode::Apply] {
        let confirm = Confirm::Typed("default".to_owned());
        refused(
            service
                .run_named(
                    &operator(),
                    "org.delete",
                    json!({"organization": "default"}),
                    mode,
                    Some(&confirm),
                )
                .await,
            |error| matches!(error, Error::Conflict(_)),
        );
    }

    for mode in [Mode::DryRun, Mode::Apply] {
        refused(
            service
                .run_named(
                    &http(&robot("acme-admin")),
                    "org.delete",
                    json!({"organization": "acme"}),
                    mode,
                    None,
                )
                .await,
            |error| matches!(error, Error::Conflict(_)),
        );
    }

    sqlx::query("INSERT INTO organizations (organization_id, name) VALUES ('emptyorg', 'Empty')")
        .execute(lake.pool())
        .await
        .unwrap();

    let dry = service
        .run_named(
            &operator(),
            "org.delete",
            json!({"organization": "emptyorg"}),
            Mode::DryRun,
            None,
        )
        .await
        .unwrap();
    assert!(matches!(dry, Outcome::WouldApply(_)));

    let question = match service
        .run_named(
            &operator(),
            "org.delete",
            json!({"organization": "emptyorg"}),
            Mode::Apply,
            None,
        )
        .await
    {
        Err(Error::ConfirmationRequired(q)) => q,
        other => panic!("expected ConfirmationRequired, got {other:?}"),
    };
    assert_eq!(question.subject.to_string(), "emptyorg");
    let stale_answer = Confirm::Answered(question.answered());

    sqlx::query("DELETE FROM organizations WHERE organization_id = 'emptyorg'")
        .execute(lake.pool())
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO organizations (organization_id, name, created_at)
         VALUES ('emptyorg', 'Empty Recreated', now() + interval '1 second')",
    )
    .execute(lake.pool())
    .await
    .unwrap();
    refused(
        apply_named(
            &service,
            &operator(),
            "org.delete",
            json!({"organization": "emptyorg"}),
            Some(&stale_answer),
        )
        .await,
        |error| matches!(error, Error::ConfirmationStale { .. }),
    );

    let fresh = match service
        .run_named(
            &operator(),
            "org.delete",
            json!({"organization": "emptyorg"}),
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
        "org.delete",
        json!({"organization": "emptyorg"}),
        Some(&fresh),
    )
    .await
    .unwrap();

    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM organizations WHERE organization_id = 'emptyorg')",
    )
    .fetch_one(lake.pool())
    .await
    .unwrap();
    assert!(!exists);
    let log = lake.log().await;
    assert_eq!(log.committed.len(), 1);
    assert_eq!(log.committed[0].command, "org.delete");
    assert_eq!(log.committed[0].target, "emptyorg");
}
