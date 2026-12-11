//! What `hook.create` and `hook.update` refuse: settings the webhook model
//! refuses (before any store call, never echoing a value), URLs whose host
//! is not public (the SSRF guard) until the instance allows the network,
//! a taken name, and a failed write that leaves nothing behind.

use liberty_manage::{Conflict, Error, Mode, ValidationError};
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::{applied, body, create, lake, service, stored, update};
use crate::fake::{http, mcp, operator, refused, robot};

/// `result` refused `field` for `reason` (a part of it).
fn refused_field<T: std::fmt::Debug>(
    result: &liberty_manage::Result<T>,
    field: &str,
    reason: &str,
) {
    let Err(Error::Invalid(ValidationError::Field {
        field: got,
        reason: why,
    })) = result
    else {
        panic!("{result:?}");
    };
    assert_eq!((*got, why.contains(reason)), (field, true), "{why}");
    assert!(!why.contains("hunter"), "never echoes a value: {why}");
}

#[sqlx::test(migrations = false)]
async fn hook_settings_are_checked_before_any_store_call(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let dir = tempfile::tempdir().unwrap();
    let service = service(&lake, dir.path()).await;
    let admin = mcp(&robot("admin"));
    for (patch, field, reason) in [
        (
            json!({"url": "ftp://user:hunter1@hooks.example.test/"}),
            "url",
            "http or https",
        ),
        (json!({"url": "hunter1 not a url"}), "url", "absolute URL"),
        (json!({"name": "  "}), "name", "empty"),
        (json!({"name": "n".repeat(201)}), "name", "at most 200"),
        (json!({"dataset": "Bad Name"}), "dataset", ""),
        (
            json!({"api_version": "2021-03-25"}),
            "api_version",
            "v1, vX or vYYYY-MM-DD",
        ),
        (json!({"http_method": "TRACE"}), "http_method", "POST"),
        (json!({"rule": {"on": []}}), "rule", "at least one"),
        (
            json!({"rule": {"on": ["created"]}}),
            "rule",
            "create, update, delete",
        ),
        (
            json!({"rule": {"on": ["create"], "filter": "_type =="}}),
            "rule",
            "filter",
        ),
        (
            json!({"rule": {"on": ["create"], "projection": "{"}}),
            "rule",
            "projection",
        ),
        (
            json!({"headers": [{"name": "Host", "value": "hunter1"}]}),
            "headers",
            "set by the delivery",
        ),
        (
            json!({"headers": [{"name": "X_Token", "value": "hunter1"}]}),
            "headers",
            "letters, digits",
        ),
        (json!({"secret": ""}), "secret", "must not be empty"),
    ] {
        let result = service
            .run_named(&admin, "hook.create", body("p1", patch), Mode::Apply, None)
            .await;
        refused_field(&result, field, reason);
    }
    let unknown = body("p1", json!({"futureField": 1}));
    let result = service
        .run_named(&admin, "hook.create", unknown, Mode::Apply, None)
        .await;
    refused(result, |e| {
        matches!(e, Error::Invalid(ValidationError::Input(_)))
    });
    assert_eq!(stored(&lake, "hunter").await.0, Vec::<String>::new());
    assert!(
        lake.log().await.denied.is_empty(),
        "an input error is no denial"
    );
}

#[sqlx::test(migrations = false)]
async fn hooks_never_reach_private_networks_unless_the_instance_allows_them(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let dir = tempfile::tempdir().unwrap();
    let service = service(&lake, dir.path()).await;
    let admin = http(&robot("admin"));
    for url in [
        "http://127.0.0.1:8080/in",
        "http://10.0.0.7/in",
        "http://169.254.169.254/latest/meta-data",
        "http://[::1]/in",
        "http://[::ffff:192.168.1.1]/in",
        "https://internal.example.test/in",
    ] {
        let made = applied(&service, &admin, create("p1", json!({"url": url})), None).await;
        refused_field(&made, "url", "Hostname not allowed");
    }
    let made = applied(
        &service,
        &admin,
        create("p1", json!({"url": "https://nowhere.test/"})),
        None,
    )
    .await;
    refused_field(&made, "url", "Hostname not resolvable: nowhere.test");
    assert_eq!(stored(&lake, "x").await.0, Vec::<String>::new());

    // Only the local operator opens a network, and never every address.
    let open = json!({"cidr": "10.0.0.0/8"});
    let remote = service
        .run_named(
            &admin,
            "hook.allow_network",
            open.clone(),
            Mode::Apply,
            None,
        )
        .await;
    refused(remote, |e| matches!(e, Error::NotOffered { .. }));
    let all = json!({"cidr": "0.0.0.0/0"});
    let wide = service
        .run_named(&operator(), "hook.allow_network", all, Mode::Apply, None)
        .await;
    refused_field(&wide, "cidr", "every address");
    let opened = service
        .run_named(&operator(), "hook.allow_network", open, Mode::Apply, None)
        .await;
    assert!(opened.is_ok(), "{opened:?}");

    let url = json!({"url": "https://internal.example.test/in"});
    let made = applied(&service, &admin, create("p1", url), None)
        .await
        .unwrap();
    let id = made.hook.id.to_string();
    let moved = update("p1", &id, json!({"url": "http://127.0.0.1/in"}));
    refused_field(
        &applied(&service, &admin, moved, None).await,
        "url",
        "Hostname not allowed",
    );
    assert_eq!(stored(&lake, "x").await.0, ["p1 Deploy true"]);
}

#[sqlx::test(migrations = false)]
async fn a_taken_name_is_a_conflict_and_a_failed_write_leaves_nothing(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let dir = tempfile::tempdir().unwrap();
    let service = service(&lake, dir.path()).await;
    let admin = http(&robot("admin"));
    applied(&service, &admin, create("p1", json!({})), None)
        .await
        .unwrap();
    let again = applied(
        &service,
        &admin,
        create("p1", json!({"name": " DEPLOY "})),
        None,
    )
    .await;
    refused(again, |e| {
        matches!(e, Error::Conflict(Conflict::WebhookNameExists))
    });
    assert_eq!(
        Error::Conflict(Conflict::WebhookNameExists).http_status(),
        409
    );
    let other = applied(
        &service,
        &admin,
        create("p1", json!({"name": "Other"})),
        None,
    )
    .await
    .unwrap();
    let rename = update("p1", other.hook.id.as_str(), json!({"name": "deploy"}));
    refused(applied(&service, &admin, rename, None).await, |e| {
        matches!(e, Error::Conflict(Conflict::WebhookNameExists))
    });

    lake.fail_on("INSERT", "audit_events").await;
    let failed = applied(
        &service,
        &admin,
        create("p1", json!({"name": "Third", "secret": "s"})),
        None,
    )
    .await;
    assert!(failed.is_err(), "{failed:?}");
    let (rows, _) = stored(&lake, "s").await;
    assert_eq!(
        rows,
        ["p1 Deploy true", "p1 Other true"],
        "the hook rolled back with its audit row"
    );
}
