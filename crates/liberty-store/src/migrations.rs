//! The embedded, forward-only schema migrations (`migrations/*.sql`) and
//! the startup check that the database matches them.

use std::time::Duration;

use liberty_core::WriteLimits;
use sqlx::migrate::{AppliedMigration, Migrate as _, MigrateError, Migration, Migrator};
use sqlx::{Connection as _, PgPool};

use crate::error::{SchemaMismatchKind, StoreError};
use crate::sqlstate::LOCK_NOT_AVAILABLE;

/// Every migration of this binary, checked at build time.
pub(crate) static MIGRATOR: Migrator = sqlx::migrate!("./migrations");

/// A queued DDL lock can stop new readers behind a long export. Release
/// it promptly and leave room for traffic before trying again. Each run
/// resumes from the migrations committed by earlier attempts.
pub(crate) async fn migrate(pool: &PgPool) -> Result<(), StoreError> {
    let mut retries = WriteLimits::MIGRATION_RETRY_DELAYS.iter();
    loop {
        match attempt(pool, WriteLimits::MIGRATION_LOCK_TIMEOUT).await {
            Err(StoreError::Migrate(error)) if lock_unavailable(&error) => {
                let Some(&delay) = retries.next() else {
                    return Err(StoreError::MigrationBlocked(error));
                };
                tokio::time::sleep(delay).await;
            }
            result => return result,
        }
    }
}

/// A detached session keeps the lifted statement timeout (for backfills
/// and index builds) out of the pool. Dropping it on failure releases
/// sqlx's session advisory lock before the next attempt.
async fn attempt(pool: &PgPool, timeout: Duration) -> Result<(), StoreError> {
    let mut conn = pool.acquire().await?.detach();
    // PostgreSQL treats zero as unlimited, even for sub-millisecond budgets.
    sqlx::query(
        "SELECT set_config('statement_timeout', '0', false), set_config('lock_timeout', $1, false)",
    )
    .bind(timeout.as_millis().max(1).to_string())
    .execute(&mut conn)
    .await?;
    MIGRATOR.run(&mut conn).await?;
    conn.close().await?;
    Ok(())
}

fn lock_unavailable(error: &MigrateError) -> bool {
    let (MigrateError::Execute(cause) | MigrateError::ExecuteMigration(cause, _)) = error else {
        return false;
    };
    crate::sqlstate::has_code(cause, LOCK_NOT_AVAILABLE)
}

/// Fails unless the database has exactly this binary's migrations applied,
/// with unchanged checksums: a server never serves a stale or foreign
/// schema.
pub(crate) async fn ensure_migrated(pool: &PgPool) -> Result<(), StoreError> {
    let table = MIGRATOR.table_name.as_ref();
    let mut conn = pool.acquire().await?;
    let exists = sqlx::query_scalar!(r#"SELECT to_regclass($1) IS NOT NULL AS "exists!""#, table)
        .fetch_one(&mut *conn)
        .await?;
    if !exists {
        return compare(MIGRATOR.iter(), &[]);
    }
    if let Some(version) = conn.dirty_version(table).await? {
        return Err(StoreError::SchemaMismatch(SchemaMismatchKind::HalfApplied(
            version,
        )));
    }
    let applied = conn.list_applied_migrations(table).await?;
    compare(MIGRATOR.iter(), &applied)
}

/// Compares this binary's up-migrations with the applied ones.
fn compare<'m>(
    known: impl Iterator<Item = &'m Migration>,
    applied: &[AppliedMigration],
) -> Result<(), StoreError> {
    let known: Vec<&Migration> = known
        .filter(|m| m.migration_type.is_up_migration())
        .collect();
    let mut pending = Vec::new();
    for migration in &known {
        match applied.iter().find(|a| a.version == migration.version) {
            None => pending.push(migration.version),
            Some(a) if a.checksum != migration.checksum => {
                return Err(StoreError::SchemaMismatch(SchemaMismatchKind::Changed(
                    migration.version,
                )));
            }
            Some(_) => {}
        }
    }
    let foreign: Vec<i64> = applied
        .iter()
        .map(|a| a.version)
        .filter(|version| !known.iter().any(|m| m.version == *version))
        .collect();
    if !foreign.is_empty() {
        return Err(StoreError::SchemaMismatch(SchemaMismatchKind::Unknown(
            foreign,
        )));
    }
    if pending.is_empty() {
        Ok(())
    } else {
        Err(StoreError::PendingMigrations(pending))
    }
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;

    use super::*;

    fn applied(version: i64, checksum: &[u8]) -> AppliedMigration {
        AppliedMigration {
            version,
            checksum: Cow::Owned(checksum.to_vec()),
        }
    }

    fn all_applied() -> Vec<AppliedMigration> {
        MIGRATOR
            .iter()
            .map(|m| applied(m.version, &m.checksum))
            .collect()
    }

    /// The shipped versions: `MIGRATOR` embeds every file of
    /// `migrations/`, so this is the one list (never typed here).
    fn versions() -> Vec<i64> {
        MIGRATOR.iter().map(|m| m.version).collect()
    }

    #[test]
    fn everything_applied_is_current() {
        assert!(compare(MIGRATOR.iter(), &all_applied()).is_ok());
    }

    #[test]
    fn migrations_are_transactional_so_lock_retries_can_resume() {
        for migration in MIGRATOR.iter() {
            assert!(
                !migration.no_tx,
                "migration {} could partially apply",
                migration.version
            );
        }
    }

    #[test]
    fn missing_migrations_are_pending() {
        let mut some = all_applied();
        some.truncate(2);
        assert!(matches!(
            compare(MIGRATOR.iter(), &some),
            Err(StoreError::PendingMigrations(p)) if p == versions()[2..]
        ));
    }

    #[test]
    fn changed_or_foreign_migrations_mismatch() {
        let mut changed = all_applied();
        changed[0] = applied(1, b"other");
        assert!(matches!(
            compare(MIGRATOR.iter(), &changed),
            Err(StoreError::SchemaMismatch(SchemaMismatchKind::Changed(1)))
        ));
        let mut newer = all_applied();
        newer.push(applied(99, b"x"));
        assert!(matches!(
            compare(MIGRATOR.iter(), &newer),
            Err(StoreError::SchemaMismatch(SchemaMismatchKind::Unknown(v))) if v == [99]
        ));
    }
}
