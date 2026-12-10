//! Offline archive findings and the corresponding operator report.

use std::fmt;

use liberty_core::{AssetId, DocumentId, ReleaseId};

use super::print::{sampled_line, system_lines};
use super::{Sampled, SystemDocumentTotals};

/// Location of a document with a remote asset. Pointers may contain
/// credentials, so the report retains only this location.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveLocation {
    /// Validated document id from the transform error.
    pub id: String,
    /// One-based line number in `data.ndjson`.
    pub line: u64,
}

/// Reconciliation of source asset IDs with the export's local binaries.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AssetComparison {
    /// Distinct source IDs.
    pub expected: u64,
    /// Expected assets with a matching file name and SHA-1.
    pub verified: u64,
    /// Source IDs without an archive file, in inventory order.
    pub missing: Sampled<AssetId>,
    /// Archive files absent from the source inventory, in archive order.
    pub unexpected: Sampled<AssetId>,
    /// Metadata keys with no file of that family and downloaded digest, in map order.
    pub orphan_metadata: Sampled<liberty_store::AssetFieldKey>,
}

impl AssetComparison {
    fn reconciled(&self) -> Reconciled<'_, AssetId> {
        Reconciled {
            noun: "asset",
            expected: self.expected,
            verified: self.verified,
            missing: &self.missing,
            unexpected: &self.unexpected,
        }
    }

    fn has_blockers(&self) -> bool {
        self.reconciled().blocks() || self.orphan_metadata.total > 0
    }

    fn print(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let advice = self.has_blockers().then_some(
            "Check the inventory scope and export warnings. Restore files and metadata from the same snapshot and repeat the check.",
        );
        self.reconciled().print(f, advice, |f| {
            sampled_line(f, "metadata without matching files", &self.orphan_metadata)
        })
    }
}

/// Independent source content identities matched against the export.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DocumentComparison {
    /// Distinct source content IDs.
    pub expected: u64,
    /// Expected content IDs with matching type and revision.
    pub verified: u64,
    /// Content IDs without an archive document, in source order.
    pub missing: Sampled<DocumentId>,
    /// Archive IDs absent from the source inventory, in archive order.
    pub unexpected: Sampled<DocumentId>,
    /// IDs whose document type differs, in archive order.
    pub changed_types: Sampled<DocumentId>,
    /// IDs whose revision differs, in archive order.
    pub changed_revisions: Sampled<DocumentId>,
}

impl DocumentComparison {
    fn reconciled(&self) -> Reconciled<'_, DocumentId> {
        Reconciled {
            noun: "document",
            expected: self.expected,
            verified: self.verified,
            missing: &self.missing,
            unexpected: &self.unexpected,
        }
    }

    fn has_blockers(&self) -> bool {
        self.reconciled().blocks()
    }

    fn print(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let advice = self.has_blockers().then_some(
            "Check access, filters and draft visibility. Pause writes, capture a fresh inventory and export together, then repeat the check.",
        );
        self.reconciled().print(f, advice, |f| {
            sampled_line(f, "document type mismatches", &self.changed_types)?;
            sampled_line(f, "document revision mismatches", &self.changed_revisions)
        })
    }
}

/// How a source inventory and the export agree on one kind of ID: the part
/// every inventory comparison shares.
struct Reconciled<'a, T> {
    /// What is compared, singular (`asset`, `document`).
    noun: &'static str,
    expected: u64,
    verified: u64,
    missing: &'a Sampled<T>,
    unexpected: &'a Sampled<T>,
}

impl<T: fmt::Display> Reconciled<'_, T> {
    /// Whether the IDs alone block the import: some source ID unverified or
    /// an archive ID the source does not have.
    fn blocks(&self) -> bool {
        self.verified != self.expected || self.unexpected.total > 0
    }

    /// The comparison: the totals, the IDs only the source has and those only
    /// the archive has, the comparison's own `findings`, then `advice`.
    fn print(
        &self,
        f: &mut fmt::Formatter<'_>,
        advice: Option<&str>,
        findings: impl FnOnce(&mut fmt::Formatter<'_>) -> fmt::Result,
    ) -> fmt::Result {
        let noun = self.noun;
        writeln!(
            f,
            "source {noun} IDs: {}, verified: {}",
            self.expected, self.verified
        )?;
        let label = format!("source {noun}s missing from export");
        sampled_line(f, &label, self.missing)?;
        let label = format!("archive {noun}s missing from source inventory");
        sampled_line(f, &label, self.unexpected)?;
        findings(f)?;
        if let Some(advice) = advice {
            writeln!(f, "{advice}")?;
        }
        Ok(())
    }
}

/// Findings from an offline archive check with the default document policies.
/// No dataset, job, or upload service is created.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ArchiveCheck {
    /// Document lines, including system documents.
    pub documents: u64,
    /// System-document routing and bounded examples of unsupported definitions.
    pub system_documents: SystemDocumentTotals,
    /// Documents with a remote asset pointer, sampled by id and line only.
    pub remote_documents: Sampled<ArchiveLocation>,
    /// Literal CDN URL occurrences in successfully transformed documents.
    pub literal_cdn_urls: u64,
    /// Cross-dataset references requiring a target check.
    pub cross_dataset_references: u64,
    /// Content identity reconciliation when a document inventory was supplied.
    pub document_inventory: Option<DocumentComparison>,
    /// Exact asset reconciliation when a source inventory was supplied.
    pub asset_inventory: Option<AssetComparison>,
    /// Entries in `assets.json`.
    pub asset_fields: u64,
    /// Files in the archive's asset directories.
    pub asset_files: u64,
    /// Asset files whose bytes do not match the SHA-1 in their export names.
    pub mismatched_assets: Sampled<AssetId>,
    /// Distinct local pointer targets absent from the source, sampled in first-use order.
    pub missing_assets: Sampled<AssetId>,
    /// Release IDs used by versions but absent from this archive. Check the target.
    pub unmatched_releases: Sampled<ReleaseId>,
    /// Release definitions the local import planner could not verify.
    pub unverified_releases: Sampled<DocumentId>,
    /// Versions with variant metadata, whose opaque scopes cannot identify releases.
    pub variant_versions: u64,
}

impl ArchiveCheck {
    /// Whether the archive has known blockers independent of the target.
    pub fn has_blockers(&self) -> bool {
        self.system_documents.has_definitions()
            || self.remote_documents.total > 0
            || self.mismatched_assets.total > 0
            || self.missing_assets.total > 0
            || self
                .document_inventory
                .as_ref()
                .is_some_and(DocumentComparison::has_blockers)
            || self
                .asset_inventory
                .as_ref()
                .is_some_and(AssetComparison::has_blockers)
    }
}

impl fmt::Display for ArchiveLocation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} (line {})", self.id, self.line)
    }
}

impl fmt::Display for ArchiveCheck {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let verdict = if self.has_blockers() {
            "archive blockers found"
        } else {
            "no known archive blockers"
        };
        writeln!(f, "Offline import check ({verdict}). Nothing was written.")?;
        writeln!(
            f,
            "document lines read: {}, asset files: {}, asset metadata entries: {}",
            self.documents, self.asset_files, self.asset_fields
        )?;
        self.release_lines(f)?;
        if let Some(inventory) = &self.document_inventory {
            inventory.print(f)?;
        }
        if let Some(inventory) = &self.asset_inventory {
            inventory.print(f)?;
        }
        sampled_line(
            f,
            "documents with remote `_sanityAsset` pointers (supply local assets before importing)",
            &self.remote_documents,
        )?;
        sampled_line(f, "asset SHA-1 mismatches", &self.mismatched_assets)?;
        sampled_line(f, "missing local asset files", &self.missing_assets)?;
        if self.mismatched_assets.total > 0 || self.missing_assets.total > 0 {
            writeln!(
                f,
                "Restore the original bytes or export the affected assets again before importing."
            )?;
        }
        if self.asset_files > 0 {
            writeln!(
                f,
                "Configure blob storage and the public CDN URL before importing."
            )?;
        }
        if self.literal_cdn_urls > 0 {
            writeln!(
                f,
                "literal CDN URLs left unchanged: {}",
                self.literal_cdn_urls
            )?;
        }
        if self.cross_dataset_references > 0 {
            writeln!(
                f,
                "cross-dataset references requiring target checks: {}",
                self.cross_dataset_references
            )?;
        }
        write!(
            f,
            "The import still checks document writes, media formats and missing assets against the target."
        )
    }
}

impl ArchiveCheck {
    fn release_lines(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        system_lines(
            &self.system_documents,
            f,
            "unsupported release and variant definitions",
        )?;
        sampled_line(
            f,
            "unverified release definitions",
            &self.unverified_releases,
        )?;
        sampled_line(
            f,
            "release IDs without archive definitions",
            &self.unmatched_releases,
        )?;
        if self.unmatched_releases.total > 0 {
            writeln!(
                f,
                "Check whether the target already contains these releases before importing their versions."
            )?;
        }
        if self.variant_versions > 0 {
            writeln!(f, "unverified variant versions: {}", self.variant_versions)?;
        }
        Ok(())
    }
}
