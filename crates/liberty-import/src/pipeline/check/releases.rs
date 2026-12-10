//! Reconcile version IDs against archive definitions in either order. The
//! planner sees an empty target and never commits its proposed mutations.

use std::collections::{HashMap, HashSet};

use liberty_core::{DocumentId, DocumentVariant, RELEASE_DOCUMENT_PREFIX, ReleaseId, Timestamp};
use liberty_mutate::{ReleaseAction, ReleaseIfExists, ReleaseView, plan_release};
use liberty_value::Value;

use super::{InventoryError, first_examples};

use crate::{ArchiveCheck, Sampled};

/// O(definitions + distinct unmatched release IDs) space, bounded by the
/// reader's system document cap. No document bodies survive the line.
pub(super) struct Inventory {
    limit: u32,
    defined: HashSet<ReleaseId>,
    pending: HashMap<ReleaseId, u64>,
    instant: Timestamp,
}

impl Inventory {
    pub(super) fn new(limit: u32) -> Result<Self, InventoryError> {
        // The import action validates publishAt without consulting the clock.
        // Use a reproducible instant for the shared action planner.
        Ok(Self {
            limit,
            defined: HashSet::new(),
            pending: HashMap::new(),
            instant: Timestamp::from_micros(0)?,
        })
    }

    /// The release planner checks the exact document fields and state. A
    /// rejected definition is present but unverified. Report only its ID,
    /// since planner messages may contain arbitrary text from the archive.
    pub(super) fn definition(
        &mut self,
        report: &mut ArchiveCheck,
        id: DocumentId,
        doc: Value,
        line: u64,
    ) -> Result<(), InventoryError> {
        let Some(name) = id.base().strip_prefix(RELEASE_DOCUMENT_PREFIX) else {
            return self.check_limit(report, line);
        };
        let Ok(release) = name.parse::<ReleaseId>() else {
            report.unverified_releases.push(id);
            return self.check_limit(report, line);
        };
        self.pending.remove(&release);
        self.check_limit(report, line)?;
        if !self.defined.insert(release.clone()) {
            report.unverified_releases.push(id);
            return Ok(());
        }
        let action = ReleaseAction::Import {
            release,
            document: doc,
            if_exists: ReleaseIfExists::Fail,
        };
        let empty = ReleaseView {
            release: None,
            versions: &[],
            published: &[],
        };
        if plan_release(&action, empty, self.instant).is_err() {
            report.unverified_releases.push(id);
        }
        Ok(())
    }

    /// An opaque variant scope names no release on its own. Never guess from a hash-shaped ID or a variant's draft bundle.
    pub(super) fn version(
        &mut self,
        report: &mut ArchiveCheck,
        id: &DocumentId,
        doc: &Value,
        line: u64,
    ) -> Result<(), InventoryError> {
        let DocumentVariant::Version(scope) = id.variant() else {
            return Ok(());
        };
        if doc.get("_system").is_some_and(|system| {
            ["variants", "variant", "scopeId"]
                .iter()
                .any(|key| system.get(key).is_some())
        }) {
            report.variant_versions += 1;
        } else if !self.defined.contains(scope) && !self.pending.contains_key(scope) {
            self.pending.insert(scope.clone(), line);
            self.check_limit(report, line)?;
        }
        Ok(())
    }

    fn check_limit(&self, report: &ArchiveCheck, line: u64) -> Result<(), InventoryError> {
        let definitions = report.system_documents.definitions_not_imported.total;
        if definitions + self.pending.len() as u64 > u64::from(self.limit) {
            return Err(InventoryError::Definitions {
                limit: self.limit,
                line,
            });
        }
        Ok(())
    }

    pub(super) fn unmatched(self) -> Sampled<ReleaseId> {
        first_examples(self.pending)
    }
}
