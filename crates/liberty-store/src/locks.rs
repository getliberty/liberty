//! The advisory-lock registry: every lock class the store takes, the one
//! global lock order, and the only Rust statements that take an advisory
//! lock (audit rows `store/lock-class-registry`,
//! `store/lock-order-sql-copies`; decision `2026-12-12-sql-structure-rules`
//! rule 7). Human review: transactions and concurrency.
//!
//! # Lock classes
//!
//! A two-key lock is `(class, key)` with a [`LockClass`]; a family lock is
//! the one-`bigint` form `liberty_write.family_lock_key(ds, base)`, a
//! different lock tag that never meets a two-key lock. Three classes are
//! also SQL functions (`liberty_write.*_lock_class()`, which the SQL
//! functions use); the test `lock_class_values_match_sql` keeps them equal.
//!
//! # Global lock order
//!
//! This order prevents inversions among advisory locks. Row locks can
//! introduce other waits.
//!
//! 0. **Dataset row**: imports, embeddings, add-ons, GraphQL deployments and
//!    dataset forks take `FOR SHARE` on a live dataset. Schema deployment and removal
//!    take `FOR NO KEY UPDATE` to serialize the workspace quota check. Tombstoning updates the row.
//!    Purge claims the tombstone `FOR NO KEY UPDATE SKIP LOCKED`, allowing
//!    foreign keys to take `FOR KEY SHARE` while it waits for Tier 1.
//!    Final deletion upgrades the row lock after taking Tier 1 exclusively.
//! 1. **Blob** `(AssetBlob, sha256 prefix)`: taken alone by claim and GC.
//!    Multi-blob operations — `purge::release_claims_batch` (`AssetBlob` +
//!    `asset_blobs FOR NO KEY UPDATE`, after claiming the tombstone) and
//!    `fork::renew_asset_claims` (`asset_blobs FOR SHARE`) — MUST lock
//!    `asset_blobs` in canonical signed-prefix order `(blob_lock_key(sha256).key,
//!    sha256)` (in SQL: `ORDER BY (get_byte(b.sha256, 0) < 128), b.sha256`,
//!    placing `0x80..=0xFF` before `0x00..=0x7F` to match signed `i32` big-endian
//!    prefixes) before touching `asset_claims` (`ORDER BY project_id, sha256`).
//! 2. **Tier 1** `(Dataset, ds)`: a dataset's (or collaboration store's)
//!    life. Shared by commits, import metadata, history maintenance, dataset
//!    forks and thread locks ([`dataset_live_lock`], or inside `take_commit_locks`);
//!    exclusive by document imports, mirror writes/bootstrap/promote, the purge
//!    and the row delete (SQL).
//! 3. **Tier 2**, by subsystem (a transaction takes only these, in this
//!    order): **2a** `(ReleaseLimit, ds)` exclusive on
//!    active-release-increasing release commits when
//!    `max_releases_per_dataset` is set; then **2b** `(ReleaseSchedule, ds)`,
//!    exclusive for schedule upserts. Otherwise shared for planned published
//!    deletes. Before planning, pessimistic action and variant attempts
//!    conservatively take it shared even for edits.
//!    Schedule deletion and parking alone require no 2b. Or `(CollaborationThread,
//!    hash(ds, root))` exclusive on a comment thread's mutations. Or
//!    `(Sequencer, ds)` (exclusive in the sequencer, mirror bootstrap/promote,
//!    the purge, retention, and via `liberty_write.sequence` on the brand-new
//!    uncommitted `target_id` during dataset forks; shared in history snapshots
//!    and time-travel dataset forks on `source_id`), which no transaction
//!    holding a family lock takes.
//! 4. **Tier 3** family locks, every key once in ascending `bigint` order:
//!    exclusive for the families an action read, shared for writes unless
//!    already exclusive. Version writes add `_.releases.<r>` shared unless the
//!    release batch acts on `r` itself. Pessimistic attempts include every
//!    version release in the read set before planning
//!    (only `liberty_write.take_family_locks`, through
//!    [`take_family_locks`] or `take_commit_locks`).
//! 5. **Row locks after Tier 1** include `import_jobs FOR UPDATE` (import),
//!    `mirror_state FOR UPDATE` (mirror writes), `documents` in id order
//!    (`commit_txn`), `txn_index`, `webhook_cursors` and `release_schedules`.
//!    Foreign keys from schedules, snapshots and retention can take
//!    `FOR KEY SHARE` on the dataset at this point.
//!
//! **Session-scoped daemon lease:** `(MirrorDaemon, ds)` is acquired non-blocking
//! (`pg_try_advisory_lock`) on a dedicated detached connection for the lifetime
//! of one `liberty shadow mirror` process; no transaction ever waits on it.
//!
//! A document import takes Tier 1 exclusively before locking the job or
//! resolving its first batch. It streams in archive order, so the complete
//! family set is unknown. One lock keeps commits and their family rechecks
//! outside every batch in the chunk, without buffering ids or upgrading
//! locks. It releases at commit. Edits can interleave between chunks.

use sqlx::PgConnection;

use crate::catalog::DatasetHandle;
use crate::error::StoreError;

/// An advisory-lock class: the first key of a two-key `(class, key)` lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LockClass {
    /// `(0, dataset)`: the sequencer, history retention and snapshots.
    Sequencer,
    /// `(1, dataset)`: a dataset's or collaboration store's life (Tier 1).
    Dataset,
    /// `(2, dataset)`: `max_releases_per_dataset` (Tier 2).
    ReleaseLimit,
    /// `(3, dataset)`: `release.schedule` against published deletes (Tier 2).
    ReleaseSchedule,
    /// `(4, hash)`: one collaboration comment thread (Tier 2).
    CollaborationThread,
    /// `(5, dataset)`: session-scoped single-daemon lease for `liberty shadow mirror`.
    MirrorDaemon,
    /// `("ASST", sha256 prefix)`: one asset blob.
    AssetBlob,
}

impl LockClass {
    /// Every class, in id order.
    pub const ALL: [Self; 7] = [
        Self::Sequencer,
        Self::Dataset,
        Self::ReleaseLimit,
        Self::ReleaseSchedule,
        Self::CollaborationThread,
        Self::MirrorDaemon,
        Self::AssetBlob,
    ];

    /// The class id, the lock's first key (as `pg_locks.classid` shows it).
    pub const fn id(self) -> i32 {
        match self {
            Self::Sequencer => 0,
            Self::Dataset => 1,
            Self::ReleaseLimit => 2,
            Self::ReleaseSchedule => 3,
            Self::CollaborationThread => 4,
            Self::MirrorDaemon => 5,
            Self::AssetBlob => 0x4153_5354,
        }
    }

    /// The `liberty_write` function that returns [`Self::id`] to SQL, for
    /// the classes SQL functions take.
    pub const fn sql_function(self) -> Option<&'static str> {
        match self {
            Self::Sequencer => Some("seq_lock_class"),
            Self::Dataset => Some("dataset_lock_class"),
            Self::CollaborationThread => Some("collab_thread_lock_class"),
            Self::ReleaseLimit | Self::ReleaseSchedule | Self::MirrorDaemon | Self::AssetBlob => {
                None
            }
        }
    }
}

/// How a two-key lock is held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LockMode {
    /// With other shared holders (`pg_advisory_xact_lock_shared`).
    Shared,
    /// Alone (`pg_advisory_xact_lock`).
    Exclusive,
}

/// Takes `(class, key)` in `mode` until `tx` ends; blocks while a
/// conflicting holder has it.
pub(crate) async fn take(
    tx: &mut PgConnection,
    class: LockClass,
    key: i32,
    mode: LockMode,
) -> Result<(), sqlx::Error> {
    let class = class.id();
    match mode {
        LockMode::Shared => {
            sqlx::query!("SELECT pg_advisory_xact_lock_shared($1, $2)", class, key)
                .execute(tx)
                .await?
        }
        LockMode::Exclusive => {
            sqlx::query!("SELECT pg_advisory_xact_lock($1, $2)", class, key)
                .execute(tx)
                .await?
        }
    };
    Ok(())
}

/// Tier 0: shares live dataset `ds`'s catalog row (`FOR SHARE`) before taking
/// Tier 1 (`Dataset`), preventing a concurrent `dataset.delete` tombstone race.
pub(crate) async fn lock_live_dataset_row(
    tx: &mut PgConnection,
    ds: &DatasetHandle,
) -> Result<(), StoreError> {
    let live = sqlx::query_scalar!(
        r#"SELECT 1 AS "one!"
           FROM public.live_datasets
           WHERE dataset_id = $1
           FOR SHARE"#,
        ds.id,
    )
    .fetch_optional(tx)
    .await?;
    if live.is_none() {
        return Err(StoreError::DatasetNotFound(ds.scope.clone()));
    }
    Ok(())
}

/// Tier 1: shares dataset `ds`'s life lock, so no purge or row delete
/// removes it before `tx` ends. The caller checks liveness itself.
pub(crate) async fn dataset_live_lock(tx: &mut PgConnection, ds: i32) -> Result<(), sqlx::Error> {
    take(tx, LockClass::Dataset, ds, LockMode::Shared).await
}

/// Attempts to acquire session-scoped advisory lock `(class, key)` on `conn`
/// without blocking (`pg_try_advisory_lock`). Returns `true` when acquired.
pub(crate) async fn try_take_session(
    conn: &mut PgConnection,
    class: LockClass,
    key: i32,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT pg_try_advisory_lock($1, $2) AS "acquired!""#,
        class.id(),
        key,
    )
    .fetch_one(conn)
    .await
}

/// Releases session-scoped advisory lock `(class, key)` on `conn`.
pub(crate) async fn release_session(
    conn: &mut PgConnection,
    class: LockClass,
    key: i32,
) -> Result<(), sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT pg_advisory_unlock($1, $2) AS "released!""#,
        class.id(),
        key,
    )
    .fetch_one(conn)
    .await
    .map(drop)
}

/// Tier 3: the family locks of `lock_bases` alone and of `ids` (by base id)
/// and `extra_shared` (bases) shared, each key once, in key order.
pub(crate) async fn take_family_locks(
    tx: &mut PgConnection,
    ds: i32,
    lock_bases: &[String],
    ids: &[String],
    extra_shared: &[String],
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "SELECT liberty_write.take_family_locks($1, $2, $3, $4)",
        ds,
        lock_bases,
        ids,
        extra_shared,
    )
    .execute(tx)
    .await
    .map(drop)
}

/// Tiers 1 and 3 of a commit that locks before it reads: the dataset
/// shared (then it must be live: `OL004`) and `lock_bases` alone, through
/// the same function `commit_txn` calls.
pub(crate) async fn take_commit_locks(
    tx: &mut PgConnection,
    ds: i32,
    lock_bases: &[String],
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "SELECT liberty_write.take_commit_locks($1, $2, '{}')",
        ds,
        lock_bases,
    )
    .execute(tx)
    .await
    .map(drop)
}

/// Tiers 1 and 2 of a comment-thread mutation: the store shared (then it
/// must be live: `OL004`) and thread `root_id` alone.
pub(crate) async fn take_collaboration_thread_lock(
    tx: &mut PgConnection,
    ds: i32,
    root_id: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "SELECT liberty_write.take_collab_thread_lock($1, $2)",
        ds,
        root_id,
    )
    .execute(tx)
    .await
    .map(drop)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::LockClass;
    use crate::sql_lint::{sources, sql_of, src};

    #[test]
    fn every_class_has_its_own_id() {
        let ids: BTreeSet<i32> = LockClass::ALL.iter().map(|class| class.id()).collect();
        assert_eq!(ids.len(), LockClass::ALL.len());
    }

    /// Whether `word` (one SQL word, lower case) takes or names an advisory
    /// lock: a `pg_*advisory*` call, a `*_lock_class()` id, a family key or
    /// a `take_*lock*` function.
    fn takes_a_lock(word: &str) -> bool {
        let word = word.strip_prefix("liberty_write.").unwrap_or(word);
        word.contains("advisory")
            || word.ends_with("_lock_class")
            || word == "family_lock_key"
            || (word.starts_with("take_") && word.contains("lock"))
    }

    /// Every advisory lock the store takes goes through this module: a
    /// statement elsewhere could take a class twice or out of the global
    /// order without anyone noticing (audit `store/lock-class-registry`).
    #[test]
    fn no_lock_is_taken_outside_the_registry() {
        let mut files = Vec::new();
        sources(&src(), &mut files);
        assert!(files.iter().any(|(name, _)| name == "locks.rs"));
        let offenders: Vec<String> = files
            .iter()
            .filter(|(name, _)| name != "locks.rs")
            .flat_map(|(name, text)| {
                let sql = sql_of(name, text);
                let lines: Vec<usize> = sql
                    .lines()
                    .enumerate()
                    .filter(|(_, line)| {
                        line.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '.'))
                            .any(|word| takes_a_lock(&word.to_ascii_lowercase()))
                    })
                    .map(|(number, _)| number + 1)
                    .collect();
                lines.into_iter().map(move |line| format!("{name}:{line}"))
            })
            .collect();
        assert!(
            offenders.is_empty(),
            "take advisory locks through `crate::locks`: {offenders:?}"
        );
    }

    #[test]
    fn a_lock_word_is_found_in_every_form() {
        for word in [
            "pg_advisory_xact_lock_shared",
            "pg_try_advisory_lock",
            "liberty_write.dataset_lock_class",
            "liberty_write.family_lock_key",
            "liberty_write.take_commit_locks",
            "take_collab_thread_lock",
        ] {
            assert!(takes_a_lock(word), "{word}");
        }
        for word in ["liberty_write.commit_txn", "live_datasets", "lock_job_row"] {
            assert!(!takes_a_lock(word), "{word}");
        }
    }
}
