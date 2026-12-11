//! The lifecycle of an origin, dry runs, audit rows, input refusals, a
//! duplicate and a rollback.

use liberty_manage::{Conflict, Error, Mode, Outcome, ValidationError};
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::{add, applied, delete, generation, lake, list};
use crate::fake::{http, mcp, refused, robot};

#[sqlx::test(migrations = false)]
async fn cors_add_list_delete_round_trip(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let admin = http(&robot("admin"));
    let before = generation(&lake, "p1").await;

    let planned = service
        .run(
            &admin,
            add("p1", "https://Studio.Example:443/", true),
            Mode::DryRun,
            None,
        )
        .await;
    let Ok(Outcome::WouldApply(event)) = planned else {
        panic!("{planned:?}");
    };
    let planned = json!({"after": {"origin": "https://studio.example", "allowCredentials": true}});
    assert_eq!(serde_json::to_value(event.change()).unwrap(), planned);
    let log = lake.log().await;
    assert!(
        log.origins.is_empty() && log.committed.is_empty(),
        "a dry run writes nothing"
    );
    assert_eq!(generation(&lake, "p1").await, before);

    let made = applied(
        &service,
        &admin,
        add("p1", "https://Studio.Example:443/", true),
        None,
    )
    .await
    .unwrap();
    assert_eq!(
        (
            made.origin.as_str(),
            made.allow_credentials,
            made.project.as_ref()
        ),
        ("https://studio.example", true, "p1"),
        "stored in the CLI's normal form"
    );
    let id = made.id.into_inner();
    let listed = applied(&service, &admin, list("p1"), None).await.unwrap();
    assert_eq!(listed, std::slice::from_ref(&made));
    let added = generation(&lake, "p1").await;
    assert!(added > before, "an add moves the generation");

    applied(&service, &admin, delete("p1", id), None)
        .await
        .unwrap();
    let left = applied(&service, &admin, list("p1"), None).await.unwrap();
    assert_eq!(left, []);
    assert!(
        generation(&lake, "p1").await > added,
        "a delete moves it again"
    );

    let log = lake.log().await;
    let rows: Vec<(String, String, Value)> = log
        .committed
        .iter()
        .map(|row| {
            assert_eq!(
                (row.actor_id.as_str(), row.project_id.as_deref()),
                ("admin", Some("p1"))
            );
            let change = serde_json::from_str(row.change.as_deref().unwrap()).unwrap();
            (row.command.clone(), row.target.clone(), change)
        })
        .collect();
    let created =
        json!({"after": {"id": id, "origin": "https://studio.example", "allowCredentials": true}});
    assert_eq!(
        rows,
        [
            ("cors.add".into(), "p1".into(), created),
            (
                "cors.delete".into(),
                id.to_string(),
                json!({"before": {"id": id}})
            ),
        ],
        "ids, the origin and the flag only; reads are not audited"
    );
}

#[sqlx::test(migrations = false)]
async fn cors_inputs_are_checked_before_any_store_call(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let admin = mcp(&robot("admin"));
    let secret = "https://user:hunter2@example.test";
    for (input, field) in [
        (
            json!({"project": "p1", "origin": "*", "allow_credentials": true}),
            "allow_credentials",
        ),
        (json!({"project": "p1", "origin": "example.test"}), "origin"),
        (
            json!({"project": "p1", "origin": "https://a.test/path"}),
            "origin",
        ),
        (json!({"project": "p1", "origin": secret}), "origin"),
    ] {
        let result = service
            .run_named(&admin, "cors.add", input, Mode::Apply, None)
            .await;
        let Err(Error::Invalid(ValidationError::Field {
            field: refused,
            reason,
        })) = result
        else {
            panic!("{result:?}");
        };
        assert_eq!(refused, field);
        assert!(
            !reason.contains("hunter2"),
            "never echoes the value: {reason}"
        );
    }
    for (name, input) in [
        (
            "cors.add",
            json!({"project": "p1", "origin": "https://a.test", "extra": 1}),
        ),
        ("cors.add", json!({"project": "p1"})),
        ("cors.delete", json!({"project": "p1", "id": 0})),
        ("cors.delete", json!({"project": "p1", "id": "one"})),
        ("cors.list", json!({"project": "p1", "all": true})),
    ] {
        let result = service
            .run_named(&admin, name, input, Mode::Apply, None)
            .await;
        refused(result, |error| {
            matches!(error, Error::Invalid(ValidationError::Input(_)))
        });
    }
    let defaulted = json!({"project": "p1", "origin": "http://localhost:3333"});
    let made = service
        .run_named(&admin, "cors.add", defaulted, Mode::Apply, None)
        .await;
    assert!(matches!(made, Ok(Outcome::Applied(_))), "{made:?}");
    let log = lake.log().await;
    assert_eq!(log.origins, ["p1 http://localhost:3333"]);
    let stored: bool = sqlx::query_scalar("SELECT allow_credentials FROM cors_origins")
        .fetch_one(lake.pool())
        .await
        .unwrap();
    assert!(
        !stored,
        "credentials default to off, as the CLI's unattended add"
    );
    assert!(log.denied.is_empty(), "an input error is no denial");
}

#[sqlx::test(migrations = false)]
async fn a_listed_origin_is_a_conflict_and_leaves_no_trace(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let admin = http(&robot("admin"));
    applied(
        &service,
        &admin,
        add("p1", "https://studio.example", true),
        None,
    )
    .await
    .unwrap();
    let after_add = generation(&lake, "p1").await;
    let again = applied(
        &service,
        &admin,
        add("p1", "https://STUDIO.example/", false),
        None,
    )
    .await;
    refused(again, |error| {
        matches!(error, Error::Conflict(Conflict::CorsOriginExists))
    });
    let conflict = Error::Conflict(Conflict::CorsOriginExists);
    assert_eq!(conflict.http_status(), 409);
    assert_eq!(
        conflict.to_string(),
        "Duplicate origin already exists for this project"
    );
    let log = lake.log().await;
    assert_eq!(log.origins, ["p1 https://studio.example"]);
    assert_eq!(log.committed.len(), 1, "the refused add is rolled back");
    assert_eq!(generation(&lake, "p1").await, after_add);
}

#[sqlx::test(migrations = false)]
async fn cors_writes_roll_back_when_their_audit_row_fails(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let admin = http(&robot("admin"));
    let made = applied(
        &service,
        &admin,
        add("p1", "https://studio.example", true),
        None,
    )
    .await
    .unwrap();
    let before = generation(&lake, "p1").await;
    // The change is written first; the audit row is the last statement.
    lake.fail_on("INSERT", "audit_events").await;
    let again = applied(
        &service,
        &admin,
        add("p1", "https://other.example", false),
        None,
    )
    .await;
    refused(again, |error| matches!(error, Error::Store(_)));
    let gone = applied(&service, &admin, delete("p1", made.id.into_inner()), None).await;
    refused(gone, |error| matches!(error, Error::Store(_)));
    let log = lake.log().await;
    assert_eq!(
        log.origins,
        ["p1 https://studio.example"],
        "each change rolled back with its audit row"
    );
    assert_eq!(log.committed.len(), 1, "only the first add");
    assert_eq!(generation(&lake, "p1").await, before, "nor moved the cache");
}
