//! Snapshot row grouping, family-guard assembly, and mutation logging for
//! release commits.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use liberty_core::{DocumentId, DocumentVariant, ReleaseId, Timestamp};
use liberty_mutate::{StoredDocument, TxnError};

use crate::error::StoreError;
use crate::write::CommitError;
use crate::write::commit::{Member, StoredRow, parse_rows};
use crate::write::plan::encode::FamilyGuard;
use crate::write::plan::planner::member_id;
use crate::write::plan::select::SelectFault;

/// Grouped snapshot rows ready for [`super::plan_release_commit`].
pub(crate) type GroupedReleaseRows = (
    Timestamp,
    HashMap<DocumentId, StoredDocument>,
    HashMap<ReleaseId, Vec<StoredDocument>>,
    HashMap<ReleaseId, Vec<StoredDocument>>,
);

/// Parses raw snapshot rows into document map + per-release version/published
/// slices, and clamps `wall_now` past every read document's `_updatedAt`.
pub(crate) fn group_release_rows(
    release_rows: Vec<StoredRow>,
    version_rows: Vec<StoredRow>,
    published_rows: Vec<StoredRow>,
    wall_now: Timestamp,
) -> Result<GroupedReleaseRows, StoreError> {
    let mut all_docs = parse_rows(release_rows)?;
    let versions = parse_rows(version_rows)?;
    let published = parse_rows(published_rows)?;

    let mut by_rel: HashMap<ReleaseId, Vec<(String, StoredDocument)>> = HashMap::new();
    let mut pub_by_rel: HashMap<ReleaseId, Vec<StoredDocument>> = HashMap::new();
    for (id, doc) in &versions {
        if let DocumentVariant::Version(rel) = id.variant() {
            by_rel
                .entry(rel.clone())
                .or_default()
                .push((id.to_string(), doc.clone()));
            if let Some(pub_doc) = published.get(&id.published()) {
                pub_by_rel
                    .entry(rel.clone())
                    .or_default()
                    .push(pub_doc.clone());
            }
        }
    }

    let sorted_versions = by_rel
        .into_iter()
        .map(|(rel, mut list)| {
            list.sort_unstable_by(|a, b| a.0.cmp(&b.0));
            (rel, list.into_iter().map(|(_, d)| d).collect())
        })
        .collect();

    all_docs.extend(versions);
    all_docs.extend(published);
    let now = all_docs
        .values()
        .fold(wall_now, |acc, doc| acc.after(doc.updated_at));
    Ok((now, all_docs, sorted_versions, pub_by_rel))
}

pub(super) fn build_family_guard(
    lock_bases: BTreeSet<String>,
    members: Vec<Member>,
) -> Result<FamilyGuard, StoreError> {
    let mut dedup: BTreeMap<String, String> = BTreeMap::new();
    for m in members {
        let doc_id = member_id(&m)?;
        if lock_bases.contains(doc_id.base()) {
            dedup.insert(m.id, m.rev);
        }
    }
    let (ids, revs) = dedup.into_iter().unzip();
    Ok(FamilyGuard {
        bases: lock_bases.into_iter().collect(),
        ids,
        revs,
    })
}

pub(super) fn map_plan_error(error: TxnError<SelectFault>) -> CommitError {
    match error {
        TxnError::Mutation(error) => CommitError::Mutation(error),
        TxnError::Source { error, .. } => error.into_commit_error(),
    }
}
