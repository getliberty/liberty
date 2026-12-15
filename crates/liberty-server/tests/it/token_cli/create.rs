//! `liberty token create`: stdout is exactly the token and a newline (so
//! `TOKEN=$(liberty token create …)` works), and only its SHA-256 digest
//! is stored.

use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::harness::{create, prepare, url_of};

#[sqlx::test(migrations = false)]
async fn token_create_prints_exactly_the_token(pool: PgPoolOptions, connect: PgConnectOptions) {
    let url = url_of(&connect);
    prepare(&url, &["p1"]);
    let token = create(&url, "p1", "editor", "ci");
    assert_eq!(token.len(), 64);
    assert!(
        token
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    );
    let db = pool.connect_with(connect).await.unwrap();
    let (stored, role): (i64, Option<String>) = sqlx::query_as(
        "SELECT count(*), max(rm.role_names[1])
         FROM public.robots r
         JOIN public.robot_memberships rm ON rm.robot_id = r.robot_id
         WHERE r.token_sha256 = sha256(convert_to($1, 'UTF8'))
           AND r.managed_by_kind = 'project'
           AND r.managed_by_id = 'p1'
           AND rm.resource_type = 'project'
           AND rm.resource_id = 'p1'",
    )
    .bind(&token)
    .fetch_one(&db)
    .await
    .unwrap();
    assert_eq!((stored, role.as_deref()), (1, Some("editor")));
}
