//! Guarded management writes: savepoint settlement (`settle`, `settle_delete`)
//! so a database refusal rolls back only its statement while keeping the
//! caller's transaction usable, and Sanity-shaped random id generation with
//! collision retries (`with_fresh_id`, `random_id`).

use futures_util::future::BoxFuture;
use sqlx::{Postgres, Transaction};

use crate::error::StoreError;
use crate::sqlstate::{is_foreign_key_violation, is_unique_violation};

/// The characters of a generated id.
const ALPHABET: &[u8; 36] = b"abcdefghijklmnopqrstuvwxyz0123456789";

/// The length of a generated project id (Sanity's: `abcd1234`).
const ID_LEN: usize = 8;

/// How many ids creation tries before giving up.
const ID_ATTEMPTS: usize = 4;

/// A write the database refused, rolled back to its savepoint: a typed
/// outcome the caller maps to its `Exists` or `NotFound`. `Taken` keeps the
/// database's error, which project creation reports after its last attempt.
#[derive(Debug)]
pub(crate) enum Refusal {
    /// A unique constraint: the name or id is taken.
    Taken(sqlx::Error),
    /// A foreign key: the parent row is gone.
    ParentGone,
}

/// What one insert under a candidate id came to.
pub(crate) type Attempt<T> = Result<Result<T, Refusal>, StoreError>;

/// Releases `savepoint` after a write that succeeded; rolls back to it after
/// a refusal ([`Refusal`]); any other failure is the call's error.
pub(crate) async fn settle<T>(
    savepoint: Transaction<'_, Postgres>,
    outcome: Result<T, sqlx::Error>,
) -> Result<Result<T, Refusal>, StoreError> {
    match outcome {
        Ok(value) => {
            savepoint.commit().await?;
            Ok(Ok(value))
        }
        Err(error) if is_unique_violation(&error) => {
            savepoint.rollback().await?;
            Ok(Err(Refusal::Taken(error)))
        }
        Err(error) if is_foreign_key_violation(&error) => {
            savepoint.rollback().await?;
            Ok(Err(Refusal::ParentGone))
        }
        Err(error) => Err(error.into()),
    }
}

/// Settles a savepoint-guarded `DELETE ... RETURNING` statement: maps a
/// foreign-key violation to `not_empty` while keeping the caller's
/// transaction usable.
pub(crate) async fn settle_delete<T>(
    savepoint: Transaction<'_, Postgres>,
    outcome: Result<Option<T>, sqlx::Error>,
    not_empty: StoreError,
) -> Result<bool, StoreError> {
    match settle(savepoint, outcome).await? {
        Ok(Some(_)) => Ok(true),
        Ok(None) => Ok(false),
        Err(Refusal::ParentGone) => Err(not_empty),
        Err(Refusal::Taken(error)) => Err(error.into()),
    }
}

/// Runs `insert` on `on` with ids from `next` until one is free, at most
/// [`ID_ATTEMPTS`] times; the last refusal is returned.
pub(crate) async fn with_fresh_id<C: ?Sized, T>(
    on: &mut C,
    mut next: impl FnMut() -> String,
    mut insert: impl for<'c> FnMut(&'c mut C, String) -> BoxFuture<'c, Attempt<T>>,
) -> Attempt<T> {
    let mut attempt = 1;
    loop {
        match insert(&mut *on, next()).await? {
            Err(Refusal::Taken(_)) if attempt < ID_ATTEMPTS => attempt += 1,
            outcome => return Ok(outcome),
        }
    }
}

/// A random 8-character id from [`ALPHABET`] (`a-z0-9`).
pub(crate) fn random_id() -> String {
    (0..ID_LEN)
        .map(|_| char::from(ALPHABET[rand::random_range(0..ALPHABET.len())]))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn taken() -> sqlx::Error {
        sqlx::Error::RowNotFound
    }

    #[tokio::test]
    async fn a_taken_id_is_retried_with_the_next() {
        let mut ids = ["taken", "free"].into_iter().map(str::to_owned);
        let mut tried = Vec::new();
        let created = with_fresh_id(
            &mut tried,
            || ids.next().unwrap(),
            |tried: &mut Vec<String>, id: String| {
                tried.push(id.clone());
                let outcome = if id == "taken" {
                    Err(Refusal::Taken(taken()))
                } else {
                    Ok(id)
                };
                Box::pin(async { Ok(outcome) })
            },
        )
        .await
        .unwrap();
        assert_eq!(created.unwrap(), "free");
        assert_eq!(tried, ["taken", "free"]);
    }

    #[tokio::test]
    async fn creation_gives_up_after_the_last_attempt() {
        let mut calls = 0;
        let outcome = with_fresh_id(
            &mut calls,
            || "taken".to_owned(),
            |calls: &mut usize, _| {
                *calls += 1;
                Box::pin(async { Ok(Err::<(), _>(Refusal::Taken(taken()))) })
            },
        )
        .await
        .unwrap();
        assert!(matches!(outcome, Err(Refusal::Taken(_))), "{outcome:?}");
        assert_eq!(calls, ID_ATTEMPTS);
    }
}
