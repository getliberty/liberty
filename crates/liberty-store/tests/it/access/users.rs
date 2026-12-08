//! Integration tests for `Store::access().users()` (`public.users`).

mod identity;

use liberty_core::{EmailError, KeyColumnBounds, UserId};
use liberty_store::{AccessError, NewUser};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::fixture;

fn uid(id: &str) -> UserId {
    id.parse().unwrap()
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn users_crud_case_insensitive_email_and_disable(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = fixture::store(pool, &connect);
    let users = store.access().users();

    let alice_id = uid("user-alice");
    let created = users
        .create(NewUser {
            id: &alice_id,
            email: "Alice@Example.test",
            name: "Alice",
            password_hash: Some("$argon2id$v=19$m=19456,t=2,p=1$salt$hash1"),
        })
        .await
        .unwrap();
    assert_eq!(created.id, alice_id);
    assert_eq!(created.email, "Alice@Example.test");
    assert_eq!(created.name, "Alice");
    assert_eq!(
        created.password_hash.as_deref(),
        Some("$argon2id$v=19$m=19456,t=2,p=1$salt$hash1")
    );
    assert!(created.disabled_at.is_none());

    assert_eq!(
        users.find_by_id(&alice_id).await.unwrap(),
        Some(created.clone())
    );
    assert_eq!(
        users.find_by_email("alice@example.test").await.unwrap(),
        Some(created.clone())
    );
    assert_eq!(
        users.find_by_email("ALICE@EXAMPLE.TEST").await.unwrap(),
        Some(created.clone())
    );
    assert_eq!(
        users.find_by_email("nobody@example.test").await.unwrap(),
        None
    );

    // Non-ASCII uppercase round-trip under COLLATE "C" (lower runs in C collation
    // on both sides so non-ASCII bytes match the users_email_lower index).
    let umlaut_id = uid("user-umlaut");
    let umlaut_user = users
        .create(NewUser {
            id: &umlaut_id,
            email: "Üser@Example.test",
            name: "Üser",
            password_hash: None,
        })
        .await
        .unwrap();
    assert_eq!(
        users.find_by_email("Üser@example.test").await.unwrap(),
        Some(umlaut_user.clone())
    );
    assert_eq!(
        users.find_by_email("ÜSER@EXAMPLE.TEST").await.unwrap(),
        Some(umlaut_user)
    );

    // Duplicate email (case-insensitive) and duplicate user id return typed errors.
    let dup_email = users
        .create(NewUser {
            id: &uid("user-other"),
            email: "alice@example.test",
            name: "Other",
            password_hash: None,
        })
        .await;
    assert!(matches!(dup_email, Err(AccessError::EmailExists)));

    let dup_id = users
        .create(NewUser {
            id: &alice_id,
            email: "other@example.test",
            name: "Other",
            password_hash: None,
        })
        .await;
    assert!(matches!(dup_id, Err(AccessError::UserExists(id)) if id == alice_id));

    // Transparent password hash update.
    users
        .update_password_hash(&alice_id, "$argon2id$v=19$m=19456,t=3,p=1$salt2$hash2")
        .await
        .unwrap();
    let updated = users.find_by_id(&alice_id).await.unwrap().unwrap();
    assert_eq!(
        updated.password_hash.as_deref(),
        Some("$argon2id$v=19$m=19456,t=3,p=1$salt2$hash2")
    );
    assert!(matches!(
        users.update_password_hash(&uid("missing"), "hash").await,
        Err(AccessError::UserNotFound(_))
    ));

    // Disable is idempotent and preserves the first disabled_at instant.
    users.disable(&alice_id).await.unwrap();
    let first_disabled = users
        .find_by_id(&alice_id)
        .await
        .unwrap()
        .unwrap()
        .disabled_at;
    assert!(first_disabled.is_some());
    users.disable(&alice_id).await.unwrap();
    let second_disabled = users
        .find_by_id(&alice_id)
        .await
        .unwrap()
        .unwrap()
        .disabled_at;
    assert_eq!(first_disabled, second_disabled);
    assert!(matches!(
        users.disable(&uid("missing")).await,
        Err(AccessError::UserNotFound(_))
    ));
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn hostile_and_overlong_emails_return_typed_error_before_sql(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = fixture::store(pool, &connect);
    let users = store.access().users();
    let id = uid("user-hostile");

    let overlong = format!(
        "{}@example.test",
        "a".repeat(KeyColumnBounds::MAX_EMAIL_BYTES)
    );
    assert!(matches!(
        users
            .create(NewUser {
                id: &id,
                email: &overlong,
                name: "Hostile",
                password_hash: None,
            })
            .await,
        Err(AccessError::InvalidEmail(EmailError::TooLong { .. }))
    ));
    assert!(matches!(
        users.find_by_email(&overlong).await,
        Err(AccessError::InvalidEmail(EmailError::TooLong { .. }))
    ));

    // Widest admitted email (320 bytes) succeeds and is indexed cleanly.
    let max_email = format!(
        "{}@example.test",
        "x".repeat(KeyColumnBounds::MAX_EMAIL_BYTES - "@example.test".len())
    );
    assert_eq!(max_email.len(), KeyColumnBounds::MAX_EMAIL_BYTES);
    let stored = users
        .create(NewUser {
            id: &id,
            email: &max_email,
            name: "Max",
            password_hash: None,
        })
        .await
        .unwrap();
    assert_eq!(stored.email, max_email);
    assert_eq!(users.find_by_email(&max_email).await.unwrap(), Some(stored));
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn find_by_email_uses_users_email_lower_index(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = fixture::store(pool, &connect);
    let users = store.access().users();
    for i in 0..200_u32 {
        let id = uid(&format!("u-{i:04}"));
        let email = format!("User{i:04}@Example.test");
        users
            .create(NewUser {
                id: &id,
                email: &email,
                name: "Bench",
                password_hash: None,
            })
            .await
            .unwrap();
    }

    let raw = PgPoolOptions::new().connect_with(connect).await.unwrap();
    sqlx::query("ANALYZE public.users")
        .execute(&raw)
        .await
        .unwrap();

    // Disable sequential scans in this transaction so Postgres proves the
    // expression index `users_email_lower` matches our exact predicate even on
    // a small test table.
    let mut tx = raw.begin().await.unwrap();
    sqlx::query("SET LOCAL enable_seqscan = off")
        .execute(&mut *tx)
        .await
        .unwrap();
    let plan_lines: Vec<String> = sqlx::query_scalar(
        r#"EXPLAIN (ANALYZE, BUFFERS)
           SELECT user_id, email, name, password_hash, created_at, disabled_at
           FROM public.users
           WHERE lower(email) COLLATE "C" = lower($1::text COLLATE "C")"#,
    )
    .bind("user0123@example.test")
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    tx.rollback().await.unwrap();
    let plan = plan_lines.join("\n");
    assert!(
        plan.contains("users_email_lower"),
        "expected users_email_lower index lookup, got:\n{plan}"
    );
    assert!(
        !plan.contains("Seq Scan"),
        "unexpected Seq Scan in find_by_email plan:\n{plan}"
    );
}
