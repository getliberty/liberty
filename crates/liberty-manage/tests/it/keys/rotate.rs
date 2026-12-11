//! `key.rotate`: after a rotation new values are sealed with the new key and
//! values sealed before still open; a key file that lags the registry is
//! refused before it seals anything.

use liberty_manage::{Conflict, Error, ValidationError};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::{Keyring, hook, opens, rotate, sealed_with, service, state};
use crate::hooks::support::lake;

#[sqlx::test(migrations = false)]
async fn rotate_then_new_values_seal_with_the_new_key_and_old_ones_open(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let (keyring, first) = Keyring::new();
    let before = service(&lake, &keyring);
    let done = rotate(&before, &first).await.unwrap();
    assert_eq!((done.previous, done.changed), (None, true));
    let old = hook(&before, "Old").await.unwrap();

    let second = keyring.add();
    let after = service(&lake, &keyring);
    let done = rotate(&after, &second).await.unwrap();
    assert_eq!((done.previous.as_ref(), done.changed), (Some(&first), true));
    let again = rotate(&after, &second).await.unwrap();
    assert!(!again.changed, "rotating to the active key changes nothing");
    let new = hook(&after, "New").await.unwrap();

    let ids = |key: &liberty_core::KeyId| (Some(key.to_string()), Some(key.to_string()));
    let rows = sealed_with(&lake).await;
    let by_hook = |id: &liberty_core::WebhookId| {
        let (_, secret, headers) = rows.iter().find(|row| row.0 == id.as_str()).unwrap();
        (secret.clone(), headers.clone())
    };
    assert_eq!(by_hook(&old), ids(&first), "the old hook keeps its key");
    assert_eq!(
        by_hook(&new),
        ids(&second),
        "a new hook seals with the new key"
    );
    assert!(
        opens(&lake, &keyring, &old).await,
        "the old value still opens"
    );
    assert!(opens(&lake, &keyring, &new).await);
    assert_eq!(state(&after, &first).await, ("retiring", 2));
    assert_eq!(state(&after, &second).await, ("active", 2));
}

#[sqlx::test(migrations = false)]
async fn a_key_file_that_lags_the_registry_is_refused(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let (keyring, first) = Keyring::new();
    let stale = service(&lake, &keyring);
    rotate(&stale, &first).await.unwrap();
    stale.check_key_file().await.unwrap();

    let second = keyring.add();
    rotate(&service(&lake, &keyring), &second).await.unwrap();
    // A process still on the old file: its start-up check names the fix.
    let error = stale.check_key_file().await;
    let Err(Error::KeyFileStale { primary, active }) = &error else {
        panic!("{error:?}");
    };
    assert_eq!((primary, active.as_ref()), (&first, Some(&second)));
    let message = error.unwrap_err().to_string();
    assert!(message.contains("restart"), "{message}");

    // Rotating to a key that is not the file's primary is refused.
    let refused = rotate(&service(&lake, &keyring), &first).await;
    assert!(
        matches!(
            &refused,
            Err(Error::Invalid(ValidationError::Field {
                field: "keyId",
                ..
            }))
        ),
        "{refused:?}"
    );
}

#[sqlx::test(migrations = false)]
async fn a_rotation_never_leaves_a_registered_key_out_of_the_file(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let (keyring, first) = Keyring::new();
    let service_one = service(&lake, &keyring);
    rotate(&service_one, &first).await.unwrap();
    hook(&service_one, "Sealed").await.unwrap();

    // Another key file, without the key that sealed the hook.
    let (other, stranger) = Keyring::new();
    let refused = rotate(&service(&lake, &other), &stranger).await;
    assert!(
        matches!(refused, Err(Error::Conflict(Conflict::KeyNotInFile))),
        "{refused:?}"
    );
    let service_two = service(&lake, &keyring);
    assert_eq!(state(&service_two, &first).await, ("active", 2));
    assert!(
        super::support::keys(&service_two)
            .await
            .iter()
            .all(|key| key.key_id != stranger),
        "the refused rotation registered nothing"
    );
}
