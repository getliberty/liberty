//! The lifecycle of a token, dry runs, audit rows without the token,
//! input refusals and a rollback.

use liberty_manage::{Error, Mode, Outcome, ValidationError};
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::{applied, create, delete, lake, list, stored};
use crate::fake::{http, mcp, refused, robot};

#[sqlx::test(migrations = false)]
async fn token_create_list_delete_round_trip(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let admin = http(&robot("admin"));

    let planned = service
        .run(&admin, create("p1", "ci", &["editor"]), Mode::DryRun, None)
        .await;
    let Ok(Outcome::WouldApply(event)) = planned else {
        panic!("{planned:?}");
    };
    let change = serde_json::to_value(event.change()).unwrap();
    assert_eq!(change["after"]["roles"], json!(["editor"]));
    assert!(stored(&lake).await.is_empty(), "a dry run writes nothing");
    assert_eq!(lake.log().await.committed.len(), 0, "nor audits");

    let made = applied(&service, &admin, create("p1", "  ci  ", &["editor"]), None)
        .await
        .unwrap();
    let token = made.token.expose().to_owned();
    assert_eq!(token.len(), 64, "256 random bits, hex");
    assert_eq!(
        (made.robot.label.as_str(), made.robot.project.as_str()),
        ("ci", "p1")
    );
    assert_eq!(made.robot.roles, ["editor"]);
    assert!(made.robot.created_at.ends_with('Z'));
    assert!(
        !format!("{made:?}").contains(&token),
        "Debug never prints the token"
    );
    let digest: Vec<u8> = sqlx::query_scalar("SELECT token_sha256 FROM robots")
        .fetch_one(lake.pool())
        .await
        .unwrap();
    assert_eq!(
        digest,
        liberty_auth::token_sha256(&token),
        "only the digest is stored"
    );

    let listed = applied(&service, &admin, list("p1"), None).await.unwrap();
    assert_eq!(listed, std::slice::from_ref(&made.robot));
    let id = made.robot.id.to_string();
    applied(&service, &admin, delete("p1", &id), None)
        .await
        .unwrap();
    let left = applied(&service, &admin, list("p1"), None).await.unwrap();
    assert_eq!(left, []);

    let log = lake.log().await;
    let rows: Vec<(String, String, Value)> = log
        .committed
        .iter()
        .map(|row| {
            let change = row.change.as_deref().unwrap();
            assert!(!change.contains(&token), "the audit never holds the token");
            assert!(!change.contains("ci"), "nor the free-text label");
            let change = serde_json::from_str(change).unwrap();
            (row.command.clone(), row.target.clone(), change)
        })
        .collect();
    assert_eq!(
        rows,
        [
            (
                "token.create".into(),
                id.clone(),
                json!({"after": {"id": id, "roles": ["editor"]}})
            ),
            (
                "token.delete".into(),
                id.clone(),
                json!({"before": {"id": id}})
            ),
        ],
        "ids and roles only; reads are not audited"
    );
}

#[sqlx::test(migrations = false)]
async fn token_inputs_are_checked_before_any_store_call(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let admin = mcp(&robot("admin"));
    let long = "x".repeat(liberty_core::ManagementLimits::MAX_ROBOT_LABEL_CHARS + 1);
    for (input, field) in [
        (json!({"project": "p1", "label": "  "}), "label"),
        (json!({"project": "p1", "label": long}), "label"),
        (json!({"project": "p1", "label": "a", "roles": []}), "roles"),
        (
            json!({"project": "p1", "label": "a", "roles": ["developer"]}),
            "roles",
        ),
        (
            json!({"project": "p1", "label": "a", "roles": ["viewer", "viewer"]}),
            "roles",
        ),
        (
            json!({"project": "p1", "label": "a", "expires_at": "tomorrow"}),
            "expires_at",
        ),
    ] {
        let result = service
            .run_named(&admin, "token.create", input, Mode::Apply, None)
            .await;
        let Err(Error::Invalid(ValidationError::Field { field: refused, .. })) = result else {
            panic!("{result:?}");
        };
        assert_eq!(refused, field);
    }
    for (name, input) in [
        ("token.create", json!({"project": "p1"})),
        (
            "token.create",
            json!({"project": "p1", "label": "a", "token": "mine"}),
        ),
        ("token.delete", json!({"project": "p1", "robot": ""})),
        ("token.list", json!({"project": "p1", "limit": 0})),
        ("token.rotate", json!({"robot": "r1"})),
    ] {
        let result = service
            .run_named(&admin, name, input, Mode::Apply, None)
            .await;
        refused(result, |error| {
            matches!(error, Error::Invalid(ValidationError::Input(_)))
        });
    }
    let defaulted = json!({"project": "p1", "label": "ci", "expires_at": "2099-01-01T00:00:00Z"});
    let made = service
        .run_named(&admin, "token.create", defaulted, Mode::Apply, None)
        .await;
    assert!(matches!(made, Ok(Outcome::Applied(_))), "{made:?}");
    assert_eq!(
        stored(&lake).await,
        ["p1 ci viewer"],
        "viewer by default, as the CLI"
    );
}

#[sqlx::test(migrations = false)]
async fn a_failed_audit_leaves_no_token(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    lake.fail_on("INSERT", "audit_events").await;
    let made = applied(
        &service,
        &http(&robot("admin")),
        create("p1", "ci", &["viewer"]),
        None,
    )
    .await;
    refused(made, |error| matches!(error, Error::Store(_)));
    assert!(
        stored(&lake).await.is_empty(),
        "the robot rolled back with its audit row"
    );
}
