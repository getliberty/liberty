//! The management plane's constraints (`0020_tenancy.sql`,
//! `0021_webhooks.sql`): the rows the database itself refuses.

use sqlx::PgPool;

/// Runs `sql` with `binds` and answers whether the database refused it.
async fn refused(pool: &PgPool, sql: &'static str, binds: &[&'static str]) -> bool {
    let mut query = sqlx::query(sql);
    for bind in binds {
        query = query.bind(*bind);
    }
    query.execute(pool).await.is_err()
}

async fn project(pool: &PgPool) {
    sqlx::query(
        "INSERT INTO projects (project_id, organization_id, display_name)
         VALUES ('p1', 'default', 'P1')",
    )
    .execute(pool)
    .await
    .unwrap();
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_project_with_an_unknown_organization_is_refused(pool: PgPool) {
    let insert = "INSERT INTO projects (project_id, display_name, organization_id)
                  VALUES ($1, 'P', $2)";
    assert!(refused(&pool, insert, &["p1", "nope"]).await);
    assert!(!refused(&pool, insert, &["p2", "default"]).await);
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn organization_slugs_are_lowercase_words(pool: PgPool) {
    let insert = "INSERT INTO organizations (organization_id, name, slug) VALUES ($1, 'O', $2)";
    for (id, slug) in [
        ("o1", "Acme"),
        ("o2", "-acme"),
        ("o3", "acme corp"),
        ("o4", ""),
    ] {
        assert!(refused(&pool, insert, &[id, slug]).await, "{slug:?}");
    }
    assert!(!refused(&pool, insert, &["o5", "acme-corp-2"]).await);
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn key_registry_holds_at_most_one_active_key(pool: PgPool) {
    let insert = "INSERT INTO key_registry (key_id, state) VALUES ($1, $2)";
    assert!(!refused(&pool, insert, &["k1", "active"]).await);
    assert!(!refused(&pool, insert, &["k2", "retiring"]).await);
    assert!(refused(&pool, insert, &["k3", "active"]).await);
    assert!(refused(&pool, insert, &["k4", "primary"]).await);
    let promote = "UPDATE key_registry SET state = 'active' WHERE key_id = $1";
    assert!(refused(&pool, promote, &["k2"]).await);
}

const HOOK: &str = "INSERT INTO webhooks (webhook_id, project_id, dataset_name, name, url,
                    http_method, api_version, rule, created_by)
                    VALUES ($1, 'p1', '*', $2, 'https://example.test/hook', $3, $4, '{}', 'u1')";

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn webhook_method_and_api_version_are_checked(pool: PgPool) {
    project(&pool).await;
    for (id, method, version) in [
        ("h1", "post", "v2025-08-04"),
        ("h2", "CONNECT", "v2025-08-04"),
        ("h3", "POST", "2025-08-04"),
        ("h4", "POST", "v2025-8-4"),
        ("h5", "POST", "vY"),
    ] {
        assert!(
            refused(&pool, HOOK, &[id, id, method, version]).await,
            "{method} {version}"
        );
    }
    for (id, method, version) in [
        ("h6", "GET", "v1"),
        ("h7", "DELETE", "vX"),
        ("h8", "PATCH", "v2025-08-04"),
    ] {
        assert!(!refused(&pool, HOOK, &[id, id, method, version]).await);
    }
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn webhook_names_are_unique_among_live_hooks_ignoring_case(pool: PgPool) {
    project(&pool).await;
    assert!(!refused(&pool, HOOK, &["h1", "Deploy", "POST", "v1"]).await);
    assert!(refused(&pool, HOOK, &["h2", "deploy", "POST", "v1"]).await);
    sqlx::query("UPDATE webhooks SET deleted_at = now()")
        .execute(&pool)
        .await
        .unwrap();
    assert!(!refused(&pool, HOOK, &["h3", "deploy", "POST", "v1"]).await);
}
