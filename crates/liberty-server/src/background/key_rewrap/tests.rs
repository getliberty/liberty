//! The re-wrap worker over a real store and key file: one tick moves every
//! value to the active key and logs what it did, ids only; a value that does
//! not open is logged by hook and reason, never its secret.

use std::sync::Arc;

use liberty_core::{Limits, WebhookId};
use liberty_manage::hooks::{Create, HookWithSecret};
use liberty_manage::instance::KeyRotate;
use liberty_manage::secrets::LocalKeyFile;
use liberty_manage::{CallContext, Handler, LocalCli, Mode, Outcome, Service};
use liberty_store::{NewProject, Store};
use liberty_testkit::{TraceCapture, canary};
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tracing_subscriber::layer::SubscriberExt as _;

use super::KeyRewrapWorker;
use crate::background::{PeriodicTask as _, TickOutcome};

/// A service over its own store on `pool`, sealing with the key file at
/// `path` as it is now.
fn service(pool: &PgPoolOptions, connect: &PgConnectOptions, path: &std::path::Path) -> Service {
    let pool = pool.clone().connect_lazy_with(connect.clone());
    let store = Store::from_pool(pool, liberty_store::StoreOptions::TEST).unwrap();
    let keys = LocalKeyFile::open(path).unwrap();
    Service::for_store(&store, Limits::DEFAULT.management)
        .unwrap()
        .with_keys(Arc::new(keys))
}

async fn run<C: Handler>(service: &Service, command: C) -> C::Output {
    let operator = CallContext::local_cli(LocalCli::claim(), "uid:0".to_owned());
    match Box::pin(service.run(&operator, command, Mode::Apply, None)).await {
        Ok(Outcome::Applied(output)) => output,
        Ok(Outcome::WouldApply(_)) => panic!("planned, not applied"),
        Err(error) => panic!("{error}"),
    }
}

/// Makes the primary key of `service`'s key file the active key.
async fn activate(service: &Service, path: &std::path::Path) {
    let key_id = LocalKeyFile::open(path).unwrap();
    let key_id = liberty_manage::secrets::KeyProvider::primary(&key_id).clone();
    run(service, KeyRotate { key_id }).await;
}

/// A hook of `p1` signed with the canary secret; its id.
async fn hook(service: &Service, name: &str) -> WebhookId {
    let create: Create = serde_json::from_value(json!({
        "project": "p1", "name": name, "dataset": "*", "api_version": "v2021-03-25",
        "url": "https://93.184.215.14/in", "rule": {"on": ["create"]},
        "secret": canary::token(),
        "headers": [{"name": "Authorization", "value": format!("Bearer {}", canary::token())}],
    }))
    .unwrap();
    let made: HookWithSecret = run(service, create).await;
    made.hook.id
}

#[sqlx::test(migrations = false)]
async fn a_tick_moves_values_and_logs_ids_only(pool: PgPoolOptions, connect: PgConnectOptions) {
    let raw = pool.clone().connect_lazy_with(connect.clone());
    let store = Store::from_pool(raw.clone(), liberty_store::StoreOptions::TEST).unwrap();
    store.migrate().await.unwrap();
    let project = NewProject {
        id: "p1".parse().unwrap(),
        display_name: "Keys".to_owned(),
        organization: liberty_store::DEFAULT_ORGANIZATION.to_owned(),
        features: Vec::new(),
    };
    store.catalog().upsert_project(&project).await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("keys");
    let (_, first) = LocalKeyFile::create(&path).unwrap();
    let before = service(&pool, &connect, &path);
    activate(&before, &path).await;
    let damaged = hook(&before, "damaged").await;
    hook(&before, "sound").await;
    // The damaged hook's wrapped data key no longer opens.
    sqlx::query(
        "UPDATE webhooks SET headers_sealed = set_byte(headers_sealed, 4 + get_byte(headers_sealed, 1),
           get_byte(headers_sealed, 4 + get_byte(headers_sealed, 1)) # 1)
         WHERE webhook_id = $1",
    )
    .bind(damaged.as_str())
    .execute(&raw)
    .await
    .unwrap();
    LocalKeyFile::append_key(&path).unwrap();
    let after = service(&pool, &connect, &path);
    activate(&after, &path).await;

    let capture = TraceCapture::default();
    let subscriber = tracing_subscriber::registry().with(capture.clone());
    let _guard = tracing::subscriber::set_default(subscriber);
    let mut worker = KeyRewrapWorker::for_service(Arc::new(after));
    assert_eq!(worker.tick().await.unwrap(), TickOutcome::Idle);

    let left: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT webhook_id, headers_key_id FROM webhooks
         WHERE secret_key_id = $1 OR headers_key_id = $1",
    )
    .bind(first.as_str())
    .fetch_all(&raw)
    .await
    .unwrap();
    assert_eq!(
        left,
        [(damaged.to_string(), Some(first.to_string()))],
        "only the damaged value stays"
    );
    let events = capture.events();
    let skipped = events
        .iter()
        .find(|event| event.fields.get("webhook") == Some(&damaged.to_string()))
        .unwrap();
    assert_eq!(skipped.level, tracing::Level::ERROR);
    assert_eq!(skipped.fields["value"], "headers");
    let moved = events
        .iter()
        .find(|event| event.fields.contains_key("rewrapped"))
        .unwrap();
    assert_eq!(moved.fields["rewrapped"], "3");
    for event in &events {
        canary::assert_absent("worker log", &format!("{:?}", event.fields));
    }
}
