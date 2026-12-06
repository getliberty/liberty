//! Single-snapshot release view loading (`_.releases.<id>`, `versions.<id>.*`,
//! matching published documents, family members, and active-release count;
//! M5 Task R2).

use std::collections::BTreeSet;

use futures_util::TryStreamExt as _;
use liberty_core::{ReleaseId, ReleaseLimits, Timestamp, VERSIONS_PREFIX};
use liberty_mutate::ReleaseAction;
use sqlx::PgExecutor;

use crate::error::StoreError;
use crate::write::{CommitBytes, InvalidWrite, Member, StoredRow};

/// Document id prefix range (`[lo, hi)`) matching every `versions.<release>.*`
/// row under `COLLATE "C"` using a `documents_pkey` index range scan.
fn version_id_range(release: &ReleaseId) -> (String, String) {
    (
        format!("{VERSIONS_PREFIX}{release}."),
        format!("{VERSIONS_PREFIX}{release}/"),
    )
}

/// The system document id (`_.releases.<release>`) for `release`, as text.
pub(crate) fn release_doc_id(release: &ReleaseId) -> String {
    release.document_id_text()
}

/// Parameters for one single-snapshot [`load_release_view`] query.
#[derive(Debug)]
pub(crate) struct ReleaseReadSpec {
    pub(crate) release_doc_ids: Vec<String>,
    pub(crate) version_lo: Vec<String>,
    pub(crate) version_hi: Vec<String>,
    pub(crate) version_limit: i64,
    pub(crate) count_active_releases: bool,
}

impl ReleaseReadSpec {
    /// Builds the minimal read spec for `actions` at `wall_now` under `limits`.
    pub(crate) fn for_actions(
        actions: &[ReleaseAction],
        limits: ReleaseLimits,
        wall_now: Timestamp,
    ) -> Self {
        let mut release_doc_ids = BTreeSet::new();
        let mut version_releases = BTreeSet::new();
        let mut count_active_releases = false;

        for action in actions {
            release_doc_ids.insert(release_doc_id(action.release_id()));
            match action {
                ReleaseAction::Publish { release, .. } | ReleaseAction::Archive { release, .. } => {
                    version_releases.insert(release.clone());
                }
                ReleaseAction::Schedule {
                    release,
                    publish_at,
                } if *publish_at <= wall_now => {
                    version_releases.insert(release.clone());
                }
                ReleaseAction::Create { .. }
                | ReleaseAction::Import { .. }
                | ReleaseAction::Unarchive { .. } => {
                    if limits.max_releases_per_dataset.is_some() {
                        count_active_releases = true;
                    }
                }
                ReleaseAction::Edit { .. }
                | ReleaseAction::Schedule { .. }
                | ReleaseAction::Unschedule { .. }
                | ReleaseAction::Delete { .. } => {}
            }
        }

        let (version_lo, version_hi): (Vec<String>, Vec<String>) =
            version_releases.iter().map(version_id_range).unzip();
        let per_release = i64::from(limits.max_versions_per_release).saturating_add(1);
        let mut version_limit = 0_i64;
        for _ in 0..version_lo.len().max(1) {
            version_limit = version_limit.saturating_add(per_release);
        }

        Self {
            release_doc_ids: release_doc_ids.into_iter().collect(),
            version_lo,
            version_hi,
            version_limit,
            count_active_releases,
        }
    }
}

/// Everything [`load_release_view`] read from one consistent PostgreSQL snapshot.
#[derive(Debug)]
pub(crate) struct ReleaseSnapshot {
    pub(crate) txn_exists: bool,
    pub(crate) release_rows: Vec<StoredRow>,
    pub(crate) version_rows: Vec<StoredRow>,
    pub(crate) published_rows: Vec<StoredRow>,
    pub(crate) members: Vec<Member>,
    pub(crate) active_release_count: u64,
    pub(crate) too_large: Option<InvalidWrite>,
}

impl ReleaseSnapshot {
    /// Total bytes of stored document bodies loaded in this snapshot.
    pub(crate) fn body_bytes(&self) -> usize {
        self.release_rows
            .iter()
            .chain(self.version_rows.iter())
            .chain(self.published_rows.iter())
            .map(StoredRow::len)
            .sum()
    }
}

/// Reads the release document(s), their version documents (`documents_pkey`
/// range scan), matching published counterparts, family members (`documents_base`),
/// and optional active release count in ONE consistent SQL statement.
pub(crate) async fn load_release_view<'c>(
    executor: impl PgExecutor<'c>,
    ds: i32,
    txn: Option<&str>,
    spec: &ReleaseReadSpec,
    budget: &mut CommitBytes,
) -> Result<ReleaseSnapshot, StoreError> {
    let mut records = sqlx::query_file!(
        "src/release/view.sql",
        ds,
        txn,
        &spec.release_doc_ids,
        &spec.version_lo,
        &spec.version_hi,
        spec.version_limit,
        spec.count_active_releases,
    )
    .fetch(executor);

    let mut snap = ReleaseSnapshot {
        txn_exists: false,
        release_rows: Vec::with_capacity(spec.release_doc_ids.len()),
        version_rows: Vec::new(),
        published_rows: Vec::new(),
        members: Vec::new(),
        active_release_count: 0,
        too_large: None,
    };

    while let Some(record) = records.try_next().await? {
        let Some(charged) = apply_view_record(
            &mut snap,
            ViewRecord {
                part: record.part,
                id: record.id,
                rev: record.rev,
                updated_at: record.updated_at,
                body: record.body,
                active_count: record.active_count,
            },
        )?
        else {
            continue;
        };
        if let Err(over) = budget.charge(charged) {
            snap.too_large = Some(over);
            break;
        }
    }
    Ok(snap)
}

struct ViewRecord {
    part: i32,
    id: Option<String>,
    rev: Option<String>,
    updated_at: Option<time::OffsetDateTime>,
    body: Option<String>,
    active_count: Option<i64>,
}

fn apply_view_record(
    snap: &mut ReleaseSnapshot,
    r: ViewRecord,
) -> Result<Option<usize>, StoreError> {
    match r.part {
        0 => {
            snap.txn_exists = true;
            Ok(None)
        }
        1..=3 => {
            let (Some(id), Some(rev), Some(updated_at), Some(body)) =
                (r.id, r.rev, r.updated_at, r.body)
            else {
                return Err(StoreError::Invariant(
                    "release view row is missing id, rev, updated_at, or body",
                ));
            };
            let len = body.len();
            let row = StoredRow::new(id, rev, updated_at, body);
            match r.part {
                1 => snap.release_rows.push(row),
                2 => snap.version_rows.push(row),
                _ => snap.published_rows.push(row),
            }
            Ok(Some(len))
        }
        4 => {
            let (Some(id), Some(rev)) = (r.id, r.rev) else {
                return Err(StoreError::Invariant(
                    "release view family member is missing id or rev",
                ));
            };
            let len = id.len() + rev.len();
            snap.members.push(Member { id, rev });
            Ok(Some(len))
        }
        5 => {
            if let Some(count) = r.active_count {
                snap.active_release_count = u64::try_from(count).map_err(|error| {
                    tracing::error!(%error, count, "negative active release count from PostgreSQL");
                    StoreError::Invariant("negative active release count from PostgreSQL")
                })?;
            }
            Ok(None)
        }
        _ => Err(StoreError::Invariant("view.sql returns parts 0..=5")),
    }
}
