//! Start-up on an install whose registry has no active key (decision
//! `2026-12-18-key-registry-start-up`): `Service::register_key_file`
//! registers the key file's primary as `key.init` would, audited as the
//! system, and a key file the registry does not expect is still refused.

use liberty_core::{KeyId, WebhookId};
use liberty_manage::instance::KeyInit;
use liberty_manage::{Conflict, Error, Result, Service};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::{Keyring, hook, keys, opens, rewrap, rotate, service, state};
use crate::fake::{Lake, applied, operator};
use crate::hooks::support::lake;

/// The registry migration `0118` leaves on an install that sealed values
/// before it: every key that sealed a stored value is retiring, none is
/// active. Built here by sealing under `first` and demoting it.
async fn sealed_before_the_registry(lake: &Lake, keyring: &Keyring, first: &KeyId) -> WebhookId {
    let before = service(lake, keyring);
    rotate(&before, first).await.unwrap();
    let old = hook(&before, "Old").await.unwrap();
    sqlx::query("UPDATE key_registry SET state = 'retiring' WHERE key_id = $1")
        .bind(first.as_str())
        .execute(lake.pool())
        .await
        .unwrap();
    old
}

/// `key.init` as the local operator, with `service`'s primary key.
async fn init(service: &Service, key: &KeyId) -> Result<liberty_manage::instance::Registered> {
    let init = KeyInit {
        key_id: key.clone(),
    };
    applied(service, &operator(), init, None).await
}

#[sqlx::test(migrations = false)]
async fn an_install_that_sealed_before_the_registry_starts_and_registers_its_key_file(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let (keyring, first) = Keyring::new();
    let old = sealed_before_the_registry(&lake, &keyring, &first).await;
    let second = keyring.add();
    let started = service(&lake, &keyring);

    let done = started.register_key_file().await.unwrap().unwrap();
    assert_eq!(
        (&done.active, done.retiring.as_slice(), done.changed),
        (&second, std::slice::from_ref(&first), true)
    );
    started.check_key_file().await.unwrap();
    assert_eq!(state(&started, &second).await, ("active", 0));
    assert_eq!(state(&started, &first).await, ("retiring", 2));

    let log = lake.log().await;
    let row = log
        .committed
        .iter()
        .find(|row| row.command == "key.init")
        .unwrap();
    assert_eq!(
        (
            row.actor_kind.as_str(),
            row.actor_id.as_str(),
            row.front_end.as_str(),
            row.target.as_str()
        ),
        ("system", "key-init", "worker", second.as_str())
    );

    // The re-wrap job moves the old values; they open throughout.
    let moved = rewrap(&started, None).await.unwrap();
    assert_eq!(moved.rewrapped, 2);
    assert_eq!(state(&started, &first).await, ("retiring", 0));
    assert!(opens(&lake, &keyring, &old).await, "the old value opens");

    let again = started.register_key_file().await.unwrap();
    assert_eq!(again, None, "a registered key file registers nothing");
}

#[sqlx::test(migrations = false)]
async fn an_empty_registry_registers_the_primary_of_a_two_key_file(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let (keyring, first) = Keyring::new();
    let second = keyring.add();
    let started = service(&lake, &keyring);

    let done = started.register_key_file().await.unwrap().unwrap();
    assert_eq!((&done.active, done.retiring.as_slice()), (&second, &[][..]));
    // The older key sealed nothing (a value under an unregistered key is
    // refused by the foreign keys, and 0118 registered every key that
    // sealed one before), so it stays unregistered, as after `key init`.
    let registered: Vec<_> = keys(&started)
        .await
        .into_iter()
        .map(|key| key.key_id)
        .collect();
    assert_eq!(registered, std::slice::from_ref(&second));
    assert!(!registered.contains(&first));
    hook(&started, "New").await.unwrap();
    assert_eq!(state(&started, &second).await, ("active", 2));
}

#[sqlx::test(migrations = false)]
async fn a_stale_key_file_against_a_registered_install_is_still_refused(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let (keyring, first) = Keyring::new();
    rotate(&service(&lake, &keyring), &first).await.unwrap();
    let (other, stranger) = Keyring::new();

    let refused = service(&lake, &other).register_key_file().await;
    let Err(Error::KeyFileStale { primary, active }) = &refused else {
        panic!("{refused:?}");
    };
    assert_eq!((primary, active.as_ref()), (&stranger, Some(&first)));
    let registered: Vec<_> = keys(&service(&lake, &keyring))
        .await
        .into_iter()
        .map(|key| key.key_id)
        .collect();
    assert_eq!(registered, [first], "the refusal registered nothing");
}

#[sqlx::test(migrations = false)]
async fn concurrent_starts_register_one_key_and_the_loser_sees_the_winner(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let (keyring, primary) = Keyring::new();
    let (other, stranger) = Keyring::new();
    let (same, also_same) = (service(&lake, &keyring), service(&lake, &keyring));
    let rival = service(&lake, &other);

    let (a, b, c) = tokio::join!(
        same.register_key_file(),
        also_same.register_key_file(),
        rival.register_key_file()
    );
    let registry = keys(&same).await;
    let active: Vec<_> = registry
        .iter()
        .filter(|key| key.state == "active")
        .map(|key| key.key_id.clone())
        .collect();
    let [winner] = active.as_slice() else {
        panic!("{registry:?}");
    };
    // Every start either registered, found its key active, or saw the
    // winner's key: never a raw store error.
    for (outcome, key) in [(&a, &primary), (&b, &primary), (&c, &stranger)] {
        match outcome {
            Ok(_) => assert_eq!(key, winner),
            Err(Error::KeyFileStale {
                primary: p,
                active: Some(seen),
            }) => assert_eq!((p, seen), (key, winner)),
            Err(error) => panic!("{error:?}"),
        }
    }
    let registered = [&a, &b, &c]
        .iter()
        .filter(|outcome| matches!(outcome, Ok(Some(_))))
        .count();
    assert_eq!(registered, 1, "{a:?} {b:?} {c:?}");
}

#[sqlx::test(migrations = false)]
async fn key_init_registers_once_and_refuses_another_active_key(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let (keyring, first) = Keyring::new();
    let one = service(&lake, &keyring);
    let done = init(&one, &first).await.unwrap();
    assert!(done.changed);
    let again = init(&one, &first).await.unwrap();
    assert!(!again.changed, "repeating it changes nothing");

    // Under the registry lock, another key file sees the active key.
    let (other, stranger) = Keyring::new();
    let refused = init(&service(&lake, &other), &stranger).await;
    assert!(
        matches!(&refused, Err(Error::KeyFileStale { active: Some(active), .. }) if *active == first),
        "{refused:?}"
    );

    // A key file that lost a key still sealing values is refused.
    hook(&one, "Sealed").await.unwrap();
    sqlx::query("UPDATE key_registry SET state = 'retiring'")
        .execute(lake.pool())
        .await
        .unwrap();
    let stranded = service(&lake, &other).register_key_file().await;
    assert!(
        matches!(stranded, Err(Error::Conflict(Conflict::KeyNotInFile))),
        "{stranded:?}"
    );
    assert_eq!(state(&one, &first).await, ("retiring", 2), "rolled back");
}
