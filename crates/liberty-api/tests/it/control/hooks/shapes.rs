//! The answers the CLI and the webhooks API read: a created hook with its
//! secret once, listed and read without it, edited, deleted.

use http::StatusCode;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::{HOOKS, Keys, call, create_body, server};
use crate::data::lake::{issue, store};

#[sqlx::test]
async fn hooks_create_list_read_edit_delete(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = store(pool, &connect, &[]).await;
    let admin = issue(&store, "p1", "administrator").await;
    let server = server(store, Keys::File(&connect)).await;
    let mut body = create_body("Deploy");
    body["secret"] = json!("s3cret-value");
    body["headers"] = json!({"Authorization": "Bearer t0ken"});

    let created = call(&server, "POST", HOOKS, &admin, &body).await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.body);
    let mut hook = created.json();
    let id = hook["id"].as_str().unwrap().to_owned();
    let created_at = hook["createdAt"].take();
    let created_by = hook["createdByUserId"].take();
    assert!(created_at.as_str().is_some_and(|at| at.ends_with('Z')));
    assert!(created_by.as_str().is_some_and(|by| !by.is_empty()));
    assert_eq!(
        hook,
        json!({"id": id, "projectId": "p1", "type": "document", "name": "Deploy",
               "description": null, "dataset": "*", "url": "https://93.184.215.14/in",
               "httpMethod": "POST", "apiVersion": "v2021-03-25",
               "rule": {"on": ["create", "update"], "filter": "_type == \"post\"",
                        "projection": null},
               "includeDrafts": false, "includeAllVersions": false,
               "headers": {"Authorization": "Bearer t0ken"}, "secret": "s3cret-value",
               "isDisabled": false, "isDisabledByUser": false, "createdAt": null,
               "createdByUserId": null, "deletedAt": null})
    );
    hook["createdAt"] = created_at;
    hook["createdByUserId"] = created_by;
    hook["secret"] = Value::Null;

    let listed = call(&server, "GET", HOOKS, &admin, &Value::Null).await;
    assert_eq!(listed.status, StatusCode::OK, "{:?}", listed.body);
    assert_eq!(
        listed.json(),
        json!([hook]),
        "the secret is never read back"
    );
    let item = format!("{HOOKS}/{id}");
    let read = call(&server, "GET", &item, &admin, &Value::Null).await;
    assert_eq!(read.json(), hook);

    let patch = json!({"name": "Rebuild", "isDisabledByUser": true, "description": "nightly"});
    let edited = call(&server, "PATCH", &item, &admin, &patch).await;
    assert_eq!(edited.status, StatusCode::OK, "{:?}", edited.body);
    for (field, value) in [
        ("name", json!("Rebuild")),
        ("description", json!("nightly")),
        ("isDisabled", json!(true)),
        ("isDisabledByUser", json!(true)),
        ("headers", json!({"Authorization": "Bearer t0ken"})),
        ("secret", Value::Null),
    ] {
        assert_eq!(edited.json()[field], value, "{field}");
    }

    let deleted = call(&server, "DELETE", &item, &admin, &Value::Null).await;
    assert_eq!(deleted.status, StatusCode::OK, "{:?}", deleted.body);
    assert_eq!(deleted.json(), json!({"id": id, "deleted": true}));
    let listed = call(&server, "GET", HOOKS, &admin, &Value::Null).await;
    assert_eq!(listed.json(), json!([]));
    let gone = call(&server, "GET", &item, &admin, &Value::Null).await;
    assert_eq!(gone.status, StatusCode::NOT_FOUND);
}
