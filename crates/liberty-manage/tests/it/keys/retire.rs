//! `key.retire`: refused while a value is sealed with the key, allowed once
//! the re-wrap moved them; a retired key never seals or opens again.

use liberty_core::KeyId;
use liberty_manage::instance::KeyRetire;
use liberty_manage::{Confirm, Conflict, Error, Missing, Result, Service};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::{Keyring, hook, rewrap, rotate, service, state};
use crate::fake::{applied, operator};
use crate::hooks::support::lake;

/// `key.retire` of `key`, confirmed with its id.
async fn retire(service: &Service, key: &KeyId) -> Result<()> {
    let confirm = Confirm::Typed(key.to_string());
    let retire = KeyRetire {
        key_id: key.clone(),
    };
    applied(service, &operator(), retire, Some(&confirm)).await
}

#[sqlx::test(migrations = false)]
async fn retire_is_refused_while_in_use_and_allowed_after_rewrap(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let (keyring, first) = Keyring::new();
    let stale = service(&lake, &keyring);
    rotate(&stale, &first).await.unwrap();
    hook(&stale, "Sealed").await.unwrap();
    let second = keyring.add();
    let current = service(&lake, &keyring);
    rotate(&current, &second).await.unwrap();

    let in_use = retire(&current, &first).await;
    assert!(
        matches!(in_use, Err(Error::Conflict(Conflict::KeyInUse))),
        "{in_use:?}"
    );
    let active = retire(&current, &second).await;
    assert!(
        matches!(active, Err(Error::Conflict(Conflict::KeyActive))),
        "{active:?}"
    );
    let unknown = retire(&current, &"knope".parse().unwrap()).await;
    assert!(
        matches!(unknown, Err(Error::NotFound(Missing::Key))),
        "{unknown:?}"
    );
    let unconfirmed = KeyRetire {
        key_id: first.clone(),
    };
    let unconfirmed = applied(&current, &operator(), unconfirmed, None).await;
    assert!(
        matches!(unconfirmed, Err(Error::ConfirmationRequired(_))),
        "{unconfirmed:?}"
    );

    assert_eq!(rewrap(&current, None).await.unwrap().rewrapped, 2);
    retire(&current, &first).await.unwrap();
    assert_eq!(state(&current, &first).await, ("retired", 0));
    retire(&current, &first).await.unwrap();

    // A process still sealing with the retired key is refused by the
    // database, and the key can never become active again.
    let late = hook(&stale, "Late").await;
    assert!(
        matches!(late, Err(Error::Conflict(Conflict::SealingKeyRefused))),
        "{late:?}"
    );
    let back = rotate(&stale, &first).await;
    assert!(
        matches!(back, Err(Error::Conflict(Conflict::KeyRetired))),
        "{back:?}"
    );
}
