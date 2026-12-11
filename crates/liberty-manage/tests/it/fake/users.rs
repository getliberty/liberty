//! People in the seeded store, and the shape of a refusal.

use liberty_manage::{Error, Principal, Result};

use super::Lake;

/// Adds a local account `id` with `email`.
pub(crate) async fn add_user(lake: &Lake, id: &str, email: &str) -> Principal {
    sqlx::query("INSERT INTO users (user_id, email, name) VALUES ($1, $2, $1)")
        .bind(id)
        .bind(email)
        .execute(lake.pool())
        .await
        .unwrap();
    Principal::User(id.parse().unwrap())
}

/// Disables account `id`: it can no longer sign in.
pub(crate) async fn disable_user(lake: &Lake, id: &str) {
    sqlx::query("UPDATE users SET disabled_at = now() WHERE user_id = $1")
        .bind(id)
        .execute(lake.pool())
        .await
        .unwrap();
}

/// Whether `result` is the refusal `expected` names.
pub(crate) fn refused<T: std::fmt::Debug>(result: Result<T>, expected: fn(&Error) -> bool) {
    match result {
        Err(error) if expected(&error) => {}
        other => panic!("unexpected: {other:?}"),
    }
}
