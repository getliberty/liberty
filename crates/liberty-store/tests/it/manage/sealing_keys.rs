//! The key registry's promises the database keeps (`0118_key_registry.sql`):
//! a sealed value names a registered key that is not retired, its key id is
//! read from its header, and a key is never retired while a value names it.

use sqlx::PgPool;

/// A format-version-1 header naming `key`, then bytes that stand for the
/// wrapped key, nonce and ciphertext (never opened here).
fn sealed(key: &str) -> Vec<u8> {
    let mut bytes = vec![1, u8::try_from(key.len()).unwrap()];
    bytes.extend_from_slice(key.as_bytes());
    bytes.extend_from_slice(&[0; 40]);
    bytes
}

async fn seal(pool: &PgPool, hook: &str, secret: &[u8]) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO webhooks (webhook_id, project_id, dataset_name, name, url, http_method,
                               api_version, rule, created_by, secret_sealed)
         VALUES ($1, 'p1', '*', $1, 'https://example.test/hook', 'POST', 'v2025-08-04', '{}',
                 'u1', $2)",
    )
    .bind(hook)
    .bind(secret)
    .execute(pool)
    .await
    .map(drop)
}

fn constraint(error: &sqlx::Error) -> Option<&str> {
    error.as_database_error()?.constraint()
}

fn code(error: &sqlx::Error) -> Option<String> {
    Some(error.as_database_error()?.code()?.into_owned())
}

async fn set_state(pool: &PgPool, key: &str, state: &str) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE key_registry SET state = $2 WHERE key_id = $1")
        .bind(key)
        .bind(state)
        .execute(pool)
        .await
        .map(drop)
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_sealed_value_names_a_registered_unretired_key(pool: PgPool) {
    sqlx::raw_sql(
        "INSERT INTO projects (project_id, organization_id, display_name)
         VALUES ('p1', 'default', 'P1');
         INSERT INTO key_registry (key_id, state) VALUES ('k1', 'active'), ('k0', 'retired')",
    )
    .execute(&pool)
    .await
    .unwrap();

    seal(&pool, "h1", &sealed("k1")).await.unwrap();
    let key: Option<String> =
        sqlx::query_scalar("SELECT secret_key_id FROM webhooks WHERE webhook_id = 'h1'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(key.as_deref(), Some("k1"), "read from the header");

    for key in ["k9", "k0"] {
        let error = seal(&pool, "h2", &sealed(key)).await.unwrap_err();
        assert_eq!(
            constraint(&error),
            Some("webhooks_secret_key_fkey"),
            "{key}"
        );
    }
    let mut version_two = sealed("k1");
    version_two[0] = 2;
    for header in [version_two, vec![1, 9, b'k']] {
        let error = seal(&pool, "h3", &header).await.unwrap_err();
        assert_eq!(code(&error).as_deref(), Some("22P03"), "{error}");
    }

    let error = set_state(&pool, "k1", "retired").await.unwrap_err();
    assert_eq!(constraint(&error), Some("webhooks_secret_key_fkey"));
    sqlx::query("UPDATE webhooks SET secret_sealed = NULL WHERE webhook_id = 'h1'")
        .execute(&pool)
        .await
        .unwrap();
    set_state(&pool, "k1", "retired").await.unwrap();
}
