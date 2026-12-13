//! `KeyFlags::service` over a real store: an install with a key file and no
//! active key starts, registering the file's primary with one info line
//! (ids only), and a key file the registry does not expect still refuses.

use liberty_core::Limits;
use liberty_manage::secrets::LocalKeyFile;
use liberty_store::{Store, StoreOptions};
use liberty_testkit::TraceCapture;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tracing_subscriber::layer::SubscriberExt as _;

use super::KeyFlags;

async fn store(pool: &PgPoolOptions, connect: &PgConnectOptions) -> Store {
    let pool = pool.clone().connect_lazy_with(connect.clone());
    let store = Store::from_pool(pool, StoreOptions::TEST).unwrap();
    store.migrate().await.unwrap();
    store
}

#[sqlx::test(migrations = false)]
async fn a_key_file_without_an_active_key_starts_and_registers_its_primary(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("keys");
    let (_, first) = LocalKeyFile::create(&path).unwrap();
    let (_, second) = LocalKeyFile::append_key(&path).unwrap();
    let flags = KeyFlags {
        key_file: Some(path),
    };

    let capture = TraceCapture::default();
    let subscriber = tracing_subscriber::registry().with(capture.clone());
    let guard = tracing::subscriber::set_default(subscriber);
    flags
        .service(&store(&pool, &connect).await, &Limits::DEFAULT)
        .await
        .unwrap();
    let registrations = || -> Vec<_> {
        capture
            .events()
            .into_iter()
            .filter(|event| event.fields.contains_key("active"))
            .collect()
    };
    let events = registrations();
    let [registered] = events.as_slice() else {
        panic!("{events:?}");
    };
    assert_eq!(registered.level, tracing::Level::INFO);
    assert_eq!(registered.fields["active"], second.as_str());
    assert!(!format!("{:?}", registered.fields).contains(first.as_str()));

    // A second start (another host, a restart) finds it registered.
    flags
        .service(&store(&pool, &connect).await, &Limits::DEFAULT)
        .await
        .unwrap();
    assert_eq!(registrations().len(), 1, "nothing more to register");
    drop(guard);

    let other = dir.path().join("other");
    LocalKeyFile::create(&other).unwrap();
    let stale = KeyFlags {
        key_file: Some(other),
    };
    let Err(error) = stale
        .service(&store(&pool, &connect).await, &Limits::DEFAULT)
        .await
    else {
        panic!("a key file the registry does not expect started");
    };
    let message = format!("{error:#}");
    assert!(message.contains(second.as_str()), "{message}");
    assert!(message.contains("restart"), "{message}");
}
