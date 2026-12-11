//! Writing and reading key files: `create` never overwrites, `append_key`
//! keeps every key and adds a primary, and a missing, foreign or unchecked
//! key file is a typed error that names the fix.

use std::os::unix::fs::PermissionsExt as _;

use liberty_manage::secrets::{KeyError, KeyProvider as _, LocalKeyFile, SealError};
use liberty_manage::{Error, Service};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::{Keyring, hook};
use crate::hooks::support::{lake, names};

#[test]
fn a_key_file_is_written_private_and_grows_one_key_at_a_time() {
    let (keyring, first) = Keyring::new();
    let mode = std::fs::metadata(keyring.path())
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    let created = LocalKeyFile::create(keyring.path());
    assert!(
        matches!(created, Err(SealError::Key(KeyError::Exists { .. }))),
        "{created:?}"
    );
    let second = keyring.add();
    assert_ne!(first, second);
    let keys = keyring.keys();
    assert_eq!(keys.primary(), &second);
    assert!(keys.holds(&first) && keys.holds(&second));
    let text = std::fs::read_to_string(keyring.path()).unwrap();
    assert_eq!(
        text.lines().filter(|line| !line.starts_with('#')).count(),
        2
    );
    let mode = std::fs::metadata(keyring.path())
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600, "the replacement is private too");
    let dir = keyring.path().parent().unwrap();
    let mut left: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    left.sort();
    assert_eq!(left, ["keys", "keys.lock"], "no staged copy left");
    let lock = keyring.path().with_file_name("keys.lock");
    let lock = std::fs::metadata(lock).unwrap();
    assert_eq!((lock.len(), lock.permissions().mode() & 0o777), (0, 0o600));
}

/// Rotations racing on one file each keep every key: the read, the staged
/// copy and the rename happen under the file's lock.
#[test]
fn concurrent_rotations_never_lose_a_key() {
    let (keyring, first) = Keyring::new();
    let added: Vec<_> = std::thread::scope(|scope| {
        let rotations: Vec<_> = (0..4)
            .map(|_| scope.spawn(|| (0..4).map(|_| keyring.add()).collect::<Vec<_>>()))
            .collect();
        rotations
            .into_iter()
            .flat_map(|rotation| rotation.join().unwrap())
            .collect()
    });
    let keys = keyring.keys();
    for id in added.iter().chain([&first]) {
        assert!(keys.holds(id), "key {id} was lost");
    }
    let text = std::fs::read_to_string(keyring.path()).unwrap();
    let lines = text.lines().filter(|line| !line.starts_with('#')).count();
    assert_eq!(lines, added.len() + 1);
}

#[test]
fn a_missing_or_open_key_file_is_a_typed_error() {
    let (keyring, _) = Keyring::new();
    let missing = keyring.path().with_file_name("absent");
    let error = LocalKeyFile::open(&missing).unwrap_err();
    assert!(matches!(error, KeyError::Missing { .. }), "{error:?}");
    assert!(error.to_string().contains("absent"), "{error}");
    let error = LocalKeyFile::append_key(&missing).unwrap_err();
    assert!(
        matches!(error, SealError::Key(KeyError::Missing { .. })),
        "{error:?}"
    );

    std::fs::set_permissions(keyring.path(), std::fs::Permissions::from_mode(0o644)).unwrap();
    let before = std::fs::read(keyring.path()).unwrap();
    let error = LocalKeyFile::append_key(keyring.path()).unwrap_err();
    assert!(matches!(error, SealError::Key(_)), "{error:?}");
    assert_eq!(
        std::fs::read(keyring.path()).unwrap(),
        before,
        "left unchanged"
    );
}

#[sqlx::test(migrations = false)]
async fn an_unregistered_or_absent_key_file_is_refused_with_the_fix(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let (keyring, primary) = Keyring::new();
    let unregistered = super::support::service(&lake, &keyring);
    let error = unregistered.check_key_file().await.unwrap_err();
    assert!(
        matches!(&error, Error::KeyFileStale { primary: p, active: None } if *p == primary),
        "{error:?}"
    );
    assert!(error.to_string().contains("liberty key init"), "{error}");
    let refused = hook(&unregistered, "Unregistered").await.unwrap_err();
    assert!(
        refused.to_string().contains("liberty key init"),
        "{refused}"
    );

    let keyless: Service = lake.service().with_resolver(names());
    keyless.check_key_file().await.unwrap();
    let error = hook(&keyless, "Keyless").await.unwrap_err();
    assert!(matches!(error, Error::KeysUnavailable), "{error:?}");
    assert!(error.to_string().contains("liberty key init"), "{error}");
}
