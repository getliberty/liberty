//! Scheduled-release write locks: rejects writes to versions belonging to a
//! scheduled release and deletes of documents referenced by one.

use std::collections::{BTreeMap, BTreeSet};

use liberty_core::{DocumentId, ReleaseId, VERSIONS_PREFIX};
use liberty_value::Value;
use sqlx::PgConnection;

use super::lock_tx::ScheduledLockTargets;
use crate::error::StoreError;
use crate::write::{CommitError, CommitPool, FromPoolError, InvalidWrite};

/// Executor passed into [`check_targets`]: the write pool in optimistic
/// prepare / dry-run checks, or the open transaction connection inside the
/// commit transaction after locks are held.
pub(crate) enum LockExec<'a> {
    Pool(&'a CommitPool),
    Conn(&'a mut PgConnection),
}

impl LockExec<'_> {
    pub(crate) async fn run<T, E>(
        &mut self,
        f: impl AsyncFnOnce(&mut PgConnection) -> Result<T, E>,
    ) -> Result<T, E>
    where
        E: FromPoolError,
    {
        match self {
            Self::Pool(pool) => pool.run(f).await,
            Self::Conn(conn) => f(conn).await,
        }
    }
}

/// Checks pre-extracted `targets` against `public.release_schedules` and
/// `documents_version_strong_refs`:
///
/// 1. Rejects writes to `versions.<r>.*` when `r` is scheduled (`O(touched)` PK
///    probes on `release_schedules`).
/// 2. Rejects deletes of published documents that have a version in a scheduled
///    release (`documents_base`) or are strongly referenced (`_ref` without
///    boolean `_weak: true`) by a live scheduled version
///    (`documents_version_strong_refs` partial GIN index, `O(deleted)`).
pub(crate) async fn check_targets(
    mut exec: LockExec<'_>,
    ds: i32,
    targets: &ScheduledLockTargets,
) -> Result<(), CommitError> {
    if targets.is_empty() {
        return Ok(());
    }
    if !targets.touched_versions.is_empty() {
        check_version_writes(&mut exec, ds, &targets.touched_versions).await?;
    }
    if !targets.deleted_published.is_empty() {
        check_deleted_references(
            &mut exec,
            ds,
            &targets.deleted_published,
            &targets.exempt_releases,
        )
        .await?;
    }
    Ok(())
}

async fn check_version_writes(
    exec: &mut LockExec<'_>,
    ds: i32,
    touched: &BTreeMap<ReleaseId, DocumentId>,
) -> Result<(), CommitError> {
    let ids: Vec<String> = touched.keys().map(|r| r.as_str().to_owned()).collect();
    let locked: Option<String> = exec
        .run(async |conn| find_scheduled_version(conn, ds, &ids).await)
        .await?;
    if let Some(release_str) = locked {
        let release: ReleaseId =
            release_str
                .parse()
                .map_err(
                    |error: liberty_core::ReleaseIdError| StoreError::InvalidStoredValue {
                        column: "release_schedules.release_id",
                        value: release_str,
                        reason: error.to_string(),
                    },
                )?;
        let id = touched
            .get(&release)
            .cloned()
            .ok_or(StoreError::Invariant("locked release not in touched set"))?;
        return Err(InvalidWrite::ScheduledReleaseVersion { id, release }.into());
    }
    Ok(())
}

async fn find_scheduled_version<'c>(
    executor: impl sqlx::PgExecutor<'c>,
    ds: i32,
    release_ids: &[String],
) -> Result<Option<String>, StoreError> {
    let row = sqlx::query_scalar!(
        "SELECT release_id
           FROM public.release_schedules
          WHERE dataset_id = $1
            AND release_id = ANY($2::text[])
          ORDER BY release_id
          LIMIT 1",
        ds,
        release_ids,
    )
    .fetch_optional(executor)
    .await?;
    Ok(row)
}

async fn check_deleted_references(
    exec: &mut LockExec<'_>,
    ds: i32,
    deleted: &BTreeSet<String>,
    exempt_releases: &BTreeSet<ReleaseId>,
) -> Result<(), CommitError> {
    let exempt: Vec<String> = exempt_releases
        .iter()
        .map(|r| r.as_str().to_owned())
        .collect();
    let deleted_vec: Vec<String> = deleted.iter().cloned().collect();
    let ref_keys: Vec<String> = deleted.iter().map(|id| format!("{ds}:{id}")).collect();
    let blocked = exec
        .run(async |conn| {
            check_deleted_references_on(conn, ds, &exempt, &deleted_vec, &ref_keys).await
        })
        .await?;
    match blocked {
        None => Ok(()),
        Some(BlockedDelete::Version { release, base_id }) => {
            Err(referenced_error(&base_id, &release)?)
        }
        Some(BlockedDelete::StrongRef { release, body }) => {
            let value = Value::from_slice(body.as_bytes()).map_err(|error| {
                StoreError::InvalidDocument {
                    id: format!("{VERSIONS_PREFIX}{release}.*"),
                    reason: format!("stored body: {error}"),
                }
            })?;
            let target_id = find_strong_ref(&value, deleted).ok_or(StoreError::Invariant(
                "strong-ref index matched version without strong ref",
            ))?;
            Err(referenced_error(target_id, &release)?)
        }
    }
}

enum BlockedDelete {
    Version { release: String, base_id: String },
    StrongRef { release: String, body: String },
}

async fn active_scheduled_releases(
    conn: &mut PgConnection,
    ds: i32,
    exempt: &[String],
) -> Result<Vec<String>, StoreError> {
    Ok(sqlx::query_scalar!(
        "SELECT release_id
           FROM public.release_schedules
          WHERE dataset_id = $1
            AND NOT (release_id = ANY($2::text[]))
          ORDER BY release_id",
        ds,
        exempt,
    )
    .fetch_all(conn)
    .await?)
}

/// Checks scheduled releases, direct versions (`documents_base`), and strong
/// references (`documents_version_strong_refs` partial GIN index) on a single
/// connection checkout.
async fn check_deleted_references_on(
    conn: &mut PgConnection,
    ds: i32,
    exempt: &[String],
    deleted_bases: &[String],
    deleted_keys: &[String],
) -> Result<Option<BlockedDelete>, StoreError> {
    let scheduled = active_scheduled_releases(conn, ds, exempt).await?;
    if scheduled.is_empty() {
        return Ok(None);
    }
    if let Some(row) = sqlx::query!(
        r#"SELECT d.variant AS "variant!", d.base_id AS "base_id!"
             FROM public.documents d
            WHERE d.dataset_id = $1
              AND d.base_id = ANY($2::text[])
              AND d.variant = ANY($3::text[])
            ORDER BY d.variant, d.base_id
            LIMIT 1"#,
        ds,
        deleted_bases,
        &scheduled,
    )
    .fetch_optional(&mut *conn)
    .await?
    {
        return Ok(Some(BlockedDelete::Version {
            release: row.variant,
            base_id: row.base_id,
        }));
    }
    let hit = sqlx::query!(
        r#"SELECT d.variant AS "release_id!", d.body AS "body!"
             FROM public.documents d
            WHERE d.dataset_id = $1
              AND d.variant <> ''
              AND d.variant <> 'drafts'
              AND position('"_ref"' in d.body) > 0
              AND (d.idx -> '_system' -> 'delete') IS DISTINCT FROM 'true'::jsonb
              AND liberty_sql.version_strong_refs(d.dataset_id, d.body) && $2::text[]
              AND d.variant = ANY($3::text[])
            ORDER BY d.variant, d.id
            LIMIT 1"#,
        ds,
        deleted_keys,
        &scheduled,
    )
    .fetch_optional(&mut *conn)
    .await?;
    Ok(hit.map(|r| BlockedDelete::StrongRef {
        release: r.release_id,
        body: r.body,
    }))
}

fn find_strong_ref<'a>(value: &'a Value, deleted: &BTreeSet<String>) -> Option<&'a str> {
    match value {
        Value::Object(obj) => {
            if let Some(target) = obj.get("_ref").and_then(Value::as_str)
                && obj.get("_weak").and_then(Value::as_bool) != Some(true)
                && deleted.contains(target)
            {
                return Some(target);
            }
            for (_, v) in obj.iter() {
                if let Some(found) = find_strong_ref(v, deleted) {
                    return Some(found);
                }
            }
            None
        }
        Value::Array(items) => items.iter().find_map(|item| find_strong_ref(item, deleted)),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => None,
    }
}

fn referenced_error(doc_id: &str, release_id: &str) -> Result<CommitError, StoreError> {
    let id: DocumentId = doc_id
        .parse()
        .map_err(
            |error: liberty_core::DocumentIdError| StoreError::InvalidStoredValue {
                column: "documents.id",
                value: doc_id.to_owned(),
                reason: error.to_string(),
            },
        )?;
    let release: ReleaseId =
        release_id
            .parse()
            .map_err(
                |error: liberty_core::ReleaseIdError| StoreError::InvalidStoredValue {
                    column: "documents.variant",
                    value: release_id.to_owned(),
                    reason: error.to_string(),
                },
            )?;
    Ok(InvalidWrite::ScheduledReleaseReferenced { id, release }.into())
}
