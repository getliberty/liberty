//! Transaction-scoped advisory lock acquisition and target extraction for
//! release limits (Tier 2a), scheduled-release serialisation (Tier 2b), and
//! version-write family locks (Tier 3; M5 Task R2).
//!
//! The tiers and their order have one home: the `//!` header of
//! `crate::locks`, whose functions take every lock here.

use std::collections::{BTreeMap, BTreeSet};

use liberty_core::{
    DocumentId, DocumentVariant, RELEASE_DOCUMENT_PREFIX, ReleaseId, VERSIONS_PREFIX,
};
use liberty_mutate::TxnPlan;
use sqlx::PgConnection;

use super::ScheduleOp;
use crate::locks::{self, LockClass, LockMode};
use crate::write::CommitArgs;

/// Pre-extracted scheduled-release lock targets carried on [`crate::write::CommitArgs`]
/// so `Writer::write` re-checks them inside the commit transaction after
/// acquiring Tier 2b / Tier 3 advisory locks (closing the prepare-to-commit
/// TOCTOU window with zero cost on commits that touch no versions or deletes).
#[derive(Debug, Default, Clone)]
pub(crate) struct ScheduledLockTargets {
    pub(crate) touched_versions: BTreeMap<ReleaseId, DocumentId>,
    pub(crate) deleted_published: BTreeSet<String>,
    pub(crate) exempt_releases: BTreeSet<ReleaseId>,
}

impl ScheduledLockTargets {
    /// Extracts scheduled-release lock targets from `plan`, excluding releases
    /// being acted on by a release commit itself (`exempt_releases`).
    pub(crate) fn collect(plan: &TxnPlan<'_>, exempt_releases: BTreeSet<ReleaseId>) -> Self {
        let mut touched_versions = BTreeMap::new();
        let mut deleted_published = BTreeSet::new();
        for write in plan.writes() {
            match write.id.variant() {
                DocumentVariant::Version(rel) if !exempt_releases.contains(rel) => {
                    touched_versions
                        .entry(rel.clone())
                        .or_insert_with(|| write.id.clone());
                }
                DocumentVariant::Published if write.after.is_none() => {
                    deleted_published.insert(write.id.to_string());
                }
                DocumentVariant::Published
                | DocumentVariant::Draft
                | DocumentVariant::Version(_) => {}
            }
        }
        Self {
            touched_versions,
            deleted_published,
            exempt_releases,
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.touched_versions.is_empty() && self.deleted_published.is_empty()
    }

    fn has_version_writes(&self) -> bool {
        !self.touched_versions.is_empty()
    }

    fn has_published_deletes(&self) -> bool {
        !self.deleted_published.is_empty()
    }

    /// Release document ids (`_.releases.<r>`) for every written version's
    /// release, locked shared in Tier 3 to serialise with `release.schedule(r)`.
    fn version_release_doc_ids(&self) -> Vec<String> {
        release_lock_ids(self.touched_versions.values().map(DocumentId::to_string))
    }
}

/// The release documents (`_.releases.<r>`) the version ids among `ids`
/// belong to, sorted and distinct: the one derivation of every Tier 3
/// release lock (planned writes here, a pessimistic attempt's read set in
/// `write::commit::locked`). Each id's rendered release segment
/// (`versions.<r>.…`) decides, so an id the typed parser reads another way
/// still locks the segment it shows. O(n log n) in the ids.
pub(crate) fn release_lock_ids<S: AsRef<str>>(ids: impl IntoIterator<Item = S>) -> Vec<String> {
    let releases: BTreeSet<String> = ids
        .into_iter()
        .filter_map(|id| {
            let (release, _) = id.as_ref().strip_prefix(VERSIONS_PREFIX)?.split_once('.')?;
            Some(format!("{RELEASE_DOCUMENT_PREFIX}{release}"))
        })
        .collect();
    releases.into_iter().collect()
}

/// Acquires Tier 1 (dataset shared) → Tier 2 `ReleaseLimit` (exclusive)
/// inside `tx`, and verifies `ds` is live (`Ok(false)` means the dataset is
/// missing or tombstoned). Any `ReleaseSchedule` or Tier 3 locks are taken
/// after planning from the planned `ScheduleOp`s and `ScheduledLockTargets`.
pub(crate) async fn acquire_limit_lock(
    tx: &mut PgConnection,
    ds: i32,
) -> Result<bool, sqlx::Error> {
    locks::dataset_live_lock(&mut *tx, ds).await?;
    let live = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM public.live_datasets WHERE dataset_id = $1) AS "live!""#,
        ds,
    )
    .fetch_one(&mut *tx)
    .await?;
    if !live {
        return Ok(false);
    }
    locks::take(tx, LockClass::ReleaseLimit, ds, LockMode::Exclusive).await?;
    Ok(true)
}

/// Acquires Tier 2 `ReleaseSchedule` exclusively (for `release.schedule`)
/// or shared (for published-document deletes).
pub(crate) async fn acquire_schedule_lock(
    tx: &mut PgConnection,
    ds: i32,
    exclusive: bool,
) -> Result<(), sqlx::Error> {
    let mode = if exclusive {
        LockMode::Exclusive
    } else {
        LockMode::Shared
    };
    locks::take(tx, LockClass::ReleaseSchedule, ds, mode).await
}

/// Where a planned commit enters the global lock order.
pub(crate) enum LockStart {
    /// A guarded write has no locks yet.
    Dataset,
    /// Release planning already acquired Tier 1 and Tier 2a.
    AfterLimit,
}

/// Lock scheduled targets before the transactional recheck. For version
/// writes, take the extra release documents together with every family
/// in one ordered pass. Otherwise `commit_txn` takes Tier 3 itself.
pub(crate) async fn acquire_tx_locks(
    tx: &mut PgConnection,
    ds: i32,
    start: LockStart,
    args: &CommitArgs,
) -> Result<(), sqlx::Error> {
    let targets = &args.scheduled_lock_targets;
    let exclusive_schedule = args.schedule_ops.iter().any(ScheduleOp::is_upsert);
    let need_tier2b = exclusive_schedule || targets.has_published_deletes();
    let need_tier3 = targets.has_version_writes();
    if !need_tier2b && !need_tier3 {
        return Ok(());
    }
    if matches!(start, LockStart::Dataset) {
        locks::dataset_live_lock(&mut *tx, ds).await?;
    }
    if need_tier2b {
        acquire_schedule_lock(&mut *tx, ds, exclusive_schedule).await?;
    }
    if need_tier3 {
        let release_docs = targets.version_release_doc_ids();
        locks::take_family_locks(tx, ds, &args.families.bases, &args.ids, &release_docs).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::release_lock_ids;

    /// The rendered segment decides, sorted and distinct, and a typed
    /// version id gives the same answer as its text.
    #[test]
    fn release_locks_follow_the_rendered_segment() {
        let ids = [
            "versions.r2.a",
            "versions.r1.b",
            "versions.r1.c",
            "versions.drafts.a",
            "drafts.versions.r1.b",
            "drafts.a",
            "a",
            "versions.",
        ];
        assert_eq!(
            release_lock_ids(ids),
            ["_.releases.drafts", "_.releases.r1", "_.releases.r2"]
        );
        let typed: liberty_core::DocumentId = "versions.r1.b".parse().unwrap();
        assert_eq!(release_lock_ids([typed.to_string()]), ["_.releases.r1"]);
    }
}
