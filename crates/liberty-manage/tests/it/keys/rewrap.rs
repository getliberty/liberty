//! `key.rewrap` and the worker's `Service::rewrap_batch`: every value moves
//! to the active key, a batch that fails moves nothing and the job resumes,
//! a value that does not open is reported and kept, locked rows are skipped
//! without waiting, and delivery reads open every value throughout.

use std::time::Duration;

use liberty_core::{KeyId, WebhookId};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::{
    Keyring, SECRET, TOKEN, hook, opens, rewrap, rotate, sealed_with, service, state,
};
use crate::fake::Lake;
use crate::hooks::support::lake;

/// `lake` with `count` hooks sealed under a first key and then a rotation
/// to a second: the keyring, both keys and the hooks in id order.
async fn rotated(lake: &Lake, count: usize) -> (Keyring, KeyId, KeyId, Vec<WebhookId>) {
    let (keyring, first) = Keyring::new();
    let before = service(lake, &keyring);
    rotate(&before, &first).await.unwrap();
    let mut hooks = Vec::new();
    for n in 0..count {
        hooks.push(hook(&before, &format!("Hook {n}")).await.unwrap());
    }
    hooks.sort();
    let second = keyring.add();
    rotate(&service(lake, &keyring), &second).await.unwrap();
    (keyring, first, second, hooks)
}

/// The key each hook's secret is sealed with, in id order.
async fn secret_keys(lake: &Lake) -> Vec<String> {
    sealed_with(lake)
        .await
        .into_iter()
        .map(|(_, secret, headers)| {
            assert_eq!(secret, headers, "both values of a hook move together");
            secret.unwrap()
        })
        .collect()
}

#[sqlx::test(migrations = false)]
async fn rewrap_moves_every_value_and_resumes_after_interruption(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let (keyring, first, second, hooks) = rotated(&lake, 3).await;
    let service = service(&lake, &keyring);

    // Interrupted: the batch's transaction fails, and nothing moved.
    lake.fail_on("UPDATE", "webhooks").await;
    rewrap(&service, None).await.unwrap_err();
    assert_eq!(secret_keys(&lake).await, [first.as_str(); 3]);
    sqlx::query("DROP TRIGGER injected_failure ON webhooks")
        .execute(lake.pool())
        .await
        .unwrap();

    // Resumed from a cursor: only what follows it moves.
    let done = rewrap(&service, Some(&hooks[0])).await.unwrap();
    assert_eq!((done.rewrapped, done.more), (4, false));
    assert_eq!(done.last.as_ref(), Some(&hooks[2]));
    assert_eq!(
        secret_keys(&lake).await,
        [first.as_str(), second.as_str(), second.as_str()]
    );
    // A fresh pass finds the rest; one more finds nothing.
    assert_eq!(rewrap(&service, None).await.unwrap().rewrapped, 2);
    let idle = rewrap(&service, None).await.unwrap();
    assert_eq!((idle.rewrapped, idle.last), (0, None));
    assert_eq!(secret_keys(&lake).await, [second.as_str(); 3]);
    assert_eq!(state(&service, &first).await, ("retiring", 0));
    for id in &hooks {
        assert!(
            opens(&lake, &keyring, id).await,
            "{id} opens after the move"
        );
    }

    let log = lake.log().await;
    let audited: Vec<_> = log
        .committed
        .iter()
        .filter(|row| row.command == "key.rewrap")
        .map(|row| (row.actor_kind.as_str(), row.front_end.as_str()))
        .collect();
    assert_eq!(audited, [("local_operator", "cli"); 3]);
    for change in log.committed.iter().filter_map(|row| row.change.as_deref()) {
        for canary in [SECRET, TOKEN, "hunter"] {
            assert!(!change.contains(canary), "{canary} audited: {change}");
        }
    }
}

#[sqlx::test(migrations = false)]
async fn the_worker_is_audited_as_the_system_and_keeps_what_does_not_open(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let (keyring, first, _, hooks) = rotated(&lake, 2).await;
    // Damage the wrapped data key of the first hook's secret (after the
    // version, the key id and the wrapped key's length): the header, and so
    // its key id, stay as they were.
    sqlx::query(
        "UPDATE webhooks SET secret_sealed = set_byte(secret_sealed, 4 + get_byte(secret_sealed, 1),
           get_byte(secret_sealed, 4 + get_byte(secret_sealed, 1)) # 1)
         WHERE webhook_id = $1",
    )
    .bind(hooks[0].as_str())
    .execute(lake.pool())
    .await
    .unwrap();
    let service = service(&lake, &keyring);

    let done = service.rewrap_batch(None).await.unwrap();
    assert_eq!(done.rewrapped, 3, "every value but the damaged one");
    let [skipped] = done.skipped.as_slice() else {
        panic!("{:?}", done.skipped);
    };
    assert_eq!((&skipped.webhook, skipped.value), (&hooks[0], "secret"));
    assert!(!skipped.reason.contains(SECRET), "{}", skipped.reason);
    assert_eq!(state(&service, &first).await, ("retiring", 1));

    let log = lake.log().await;
    let row = log
        .committed
        .iter()
        .find(|row| row.command == "key.rewrap")
        .unwrap();
    assert_eq!(
        (
            row.actor_kind.as_str(),
            row.actor_id.as_str(),
            row.front_end.as_str()
        ),
        ("system", "key-rewrap", "worker")
    );
    let change = row.change.as_deref().unwrap();
    assert!(change.contains(r#""skipped":1"#), "{change}");
    assert!(!change.contains("hunter"), "{change}");
    let again = service.rewrap_batch(None).await.unwrap();
    assert_eq!((again.rewrapped, again.skipped.len()), (0, 1));
    assert_eq!(
        lake.log()
            .await
            .committed
            .iter()
            .filter(|row| row.command == "key.rewrap")
            .count(),
        2,
        "a batch that reports a value is audited"
    );
}

#[sqlx::test(migrations = false)]
async fn rewrap_runs_alongside_delivery_reads_and_hook_writes(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let (keyring, _, second, hooks) = rotated(&lake, 4).await;
    let service = service(&lake, &keyring);

    // A hook write in flight holds the first hook's row: the batch skips it
    // without waiting, and moves it on a later pass.
    let mut writer = lake.pool().begin().await.unwrap();
    sqlx::query("SELECT 1 FROM webhooks WHERE webhook_id = $1 FOR UPDATE")
        .bind(hooks[0].as_str())
        .execute(&mut *writer)
        .await
        .unwrap();
    let reads = async {
        for _ in 0..10 {
            for id in &hooks {
                assert!(opens(&lake, &keyring, id).await, "{id} opens mid-rewrap");
            }
        }
    };
    let batch = tokio::time::timeout(Duration::from_secs(30), rewrap(&service, None));
    let (done, ()) = tokio::join!(batch, reads);
    assert_eq!(done.unwrap().unwrap().rewrapped, 6, "the locked hook waits");
    writer.commit().await.unwrap();
    assert_eq!(rewrap(&service, None).await.unwrap().rewrapped, 2);
    assert_eq!(secret_keys(&lake).await, [second.as_str(); 4]);
    for id in &hooks {
        assert!(opens(&lake, &keyring, id).await);
    }
}

/// The enqueue worker's message inserts share each hook's key
/// (`FOR KEY SHARE`, the foreign key): a batch never skips a hook for it.
#[sqlx::test(migrations = false)]
async fn rewrap_is_not_starved_by_enqueued_messages(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let (keyring, _, second, hooks) = rotated(&lake, 2).await;
    let service = service(&lake, &keyring);
    let mut enqueue = lake.pool().begin().await.unwrap();
    sqlx::query("SELECT 1 FROM webhooks WHERE webhook_id = $1 FOR KEY SHARE")
        .bind(hooks[0].as_str())
        .execute(&mut *enqueue)
        .await
        .unwrap();
    let batch = tokio::time::timeout(Duration::from_secs(30), rewrap(&service, None));
    assert_eq!(
        batch.await.unwrap().unwrap().rewrapped,
        4,
        "no hook skipped"
    );
    enqueue.commit().await.unwrap();
    assert_eq!(secret_keys(&lake).await, [second.as_str(); 2]);
}
