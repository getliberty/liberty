//! Shared SHA-256 helper for management-access store tests.

use sqlx::PgPool;

/// Computes the 32-byte SHA-256 digest of `secret` using PostgreSQL's built-in
/// `sha256` function so store tests need no extra crypto dev-dependency.
pub(super) async fn pg_sha256(pool: &PgPool, secret: &str) -> [u8; 32] {
    let bytes: Vec<u8> = sqlx::query_scalar("SELECT sha256(convert_to($1, 'UTF8'))")
        .bind(secret)
        .fetch_one(pool)
        .await
        .unwrap();
    bytes.try_into().unwrap()
}
