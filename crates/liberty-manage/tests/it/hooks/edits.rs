//! `hook.update` and `hook.delete` beyond the lifecycle: a dry run changes
//! nothing, an edit is checked as a new hook would be, and a failed audit
//! write rolls the change back.

use liberty_manage::{Confirm, Error, Mode, Outcome, ValidationError};
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::{applied, create, delete, lake, service, update};
use crate::fake::{Lake, http, mcp, refused, robot};

/// Each live or deleted hook as `<name> <disabled> <live>`.
async fn hooks(lake: &Lake) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT name || ' ' || is_disabled || ' ' || (deleted_at IS NULL)
         FROM webhooks ORDER BY created_at, webhook_id",
    )
    .fetch_all(lake.pool())
    .await
    .unwrap()
}

#[sqlx::test(migrations = false)]
async fn a_hook_edit_dry_run_plans_and_a_refused_edit_changes_nothing(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let dir = tempfile::tempdir().unwrap();
    let service = service(&lake, dir.path()).await;
    let admin = http(&robot("admin"));
    let made = applied(&service, &admin, create("p1", json!({})), None)
        .await
        .unwrap();
    let id = made.hook.id.to_string();

    let rename = || update("p1", &id, json!({"name": "Rebuild", "disabled": true}));
    let planned = service.run(&admin, rename(), Mode::DryRun, None).await;
    let Ok(Outcome::WouldApply(event)) = planned else {
        panic!("{planned:?}");
    };
    let plan = serde_json::to_value(event.change()).unwrap();
    assert_eq!(plan["after"]["id"], id.as_str(), "the plan names the hook");
    assert_eq!(
        hooks(&lake).await,
        ["Deploy false true"],
        "a dry run writes nothing"
    );

    for (patch, field) in [
        (json!({"http_method": "TRACE"}), "http_method"),
        (json!({"rule": {"on": []}}), "rule"),
        (json!({"name": " "}), "name"),
        (json!({"url": "hunter1"}), "url"),
    ] {
        for mode in [Mode::DryRun, Mode::Apply] {
            let result = service
                .run(&admin, update("p1", &id, patch.clone()), mode, None)
                .await;
            let Err(Error::Invalid(ValidationError::Field { field: got, reason })) = &result else {
                panic!("{mode:?}: {result:?}");
            };
            assert_eq!(*got, field, "{mode:?}: {reason}");
            assert!(
                !reason.contains("hunter1"),
                "never echoes a value: {reason}"
            );
        }
    }
    assert_eq!(hooks(&lake).await, ["Deploy false true"]);
    assert_eq!(lake.log().await.committed.len(), 1, "only the create");

    lake.fail_on("INSERT", "audit_events").await;
    let failed = applied(&service, &admin, rename(), None).await;
    assert!(failed.is_err(), "{failed:?}");
    assert_eq!(
        hooks(&lake).await,
        ["Deploy false true"],
        "the edit rolled back with its audit row"
    );
}

#[sqlx::test(migrations = false)]
async fn a_failed_hook_delete_leaves_the_hook_live(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(pool, connect).await;
    let dir = tempfile::tempdir().unwrap();
    let service = service(&lake, dir.path()).await;
    let admin = mcp(&robot("admin"));
    let made = applied(&service, &admin, create("p1", json!({})), None)
        .await
        .unwrap();
    let id = made.hook.id.to_string();
    let asked = applied(&service, &admin, delete("p1", &id), None).await;
    let Err(Error::ConfirmationRequired(question)) = asked else {
        panic!("{asked:?}");
    };
    let answer = Confirm::Answered(question.answered());

    let planned = service
        .run(&admin, delete("p1", &id), Mode::DryRun, Some(&answer))
        .await;
    assert!(matches!(planned, Ok(Outcome::WouldApply(_))), "{planned:?}");
    assert_eq!(
        hooks(&lake).await,
        ["Deploy false true"],
        "a dry run deletes nothing"
    );

    lake.fail_on("INSERT", "audit_events").await;
    refused(
        applied(&service, &admin, delete("p1", &id), Some(&answer)).await,
        |e| {
            !matches!(
                e,
                Error::ConfirmationRequired(_) | Error::ConfirmationStale { .. }
            )
        },
    );
    assert_eq!(
        hooks(&lake).await,
        ["Deploy false true"],
        "the delete rolled back with its audit row"
    );
}
