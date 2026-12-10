//! How an [`ImportReport`] prints: one line per stage, each failure with
//! its archive path, and the next command when the import failed.

use std::fmt;

use liberty_store::PROJECTED_GROUPS_HINT;

use crate::options::ShapingOption;

use super::totals::{
    AssetFailure, AssetFailureReason, ImportReport, ImportStatus, Sampled, SystemDocumentTotals,
    archive_path,
};

impl fmt::Display for AssetFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({}): ", self.asset, archive_path(&self.asset))?;
        match &self.reason {
            AssetFailureReason::Missing => f.write_str(
                "missing from the archive (a document points at it; the export could not \
                 download it)",
            ),
            AssetFailureReason::IdMismatch { computed } => write!(
                f,
                "its bytes hash to {computed}, not the id the export names (to import it under \
                 {computed}, run a new import with `{rehash} --replace`: the option rewrites \
                 references, so it cannot join this job)",
                rehash = ShapingOption::RehashMismatchedAssets.flag()
            ),
            AssetFailureReason::TooLarge { limit } => {
                write!(f, "larger than the upload limit of {limit} bytes")
            }
            AssetFailureReason::Unreadable { message } => f.write_str(message),
        }
    }
}

impl fmt::Display for ImportReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let status = match self.status {
            ImportStatus::Complete => "complete",
            ImportStatus::Failed => "FAILED",
        };
        writeln!(f, "import job {} into {}: {status}", self.job, self.dataset)?;
        writeln!(f, "access mode: {}", self.acl_mode)?;
        self.documents_lines(f)?;
        self.asset_lines(f)?;
        self.next_steps(f)
    }
}

impl ImportReport {
    fn documents_lines(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let docs = &self.documents;
        write!(f, "documents: {} read, {} written", docs.read, docs.written)?;
        if docs.already_committed > 0 {
            write!(f, ", {} processed by earlier runs", docs.already_committed)?;
        }
        if docs.existing.total > 0 {
            write!(
                f,
                ", {} existing left as they were (--missing)",
                docs.existing.total
            )?;
        }
        writeln!(f)?;
        system_lines(
            &self.system_documents,
            f,
            "release and variant definitions NOT imported",
        )?;
        let refs = &self.references;
        writeln!(
            f,
            "references: {} cleaned, {} cross-dataset references removed",
            refs.cleaned, refs.cross_dataset_dropped
        )?;
        sampled_line(
            f,
            "documents with literal CDN URLs (kept as they are; deploy/README.md \
             \"Migrating from Sanity\" maps the host)",
            &self.literal_cdn_urls,
        )
    }

    fn asset_lines(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let assets = &self.assets;
        writeln!(
            f,
            "assets: {} created, {} already present, {} rehashed, {} failed",
            assets.created, assets.existing, assets.rehashed.total, assets.failed.total
        )?;
        if assets.not_referenced > 0 {
            writeln!(
                f,
                "  {} not uploaded: only documents that already existed point at them (--missing)",
                assets.not_referenced
            )?;
        }
        for rehashed in &assets.rehashed.first {
            writeln!(
                f,
                "  rehashed: {} -> {}",
                rehashed.expected, rehashed.computed
            )?;
        }
        for failure in &assets.failed.first {
            writeln!(f, "  failed: {failure}")?;
        }
        let unlisted = assets.failed.total - assets.failed.first.len() as u64;
        if unlisted > 0 {
            writeln!(f, "  … and {unlisted} more failed assets")?;
        }
        Ok(())
    }

    fn next_steps(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.status.is_success() {
            return Ok(());
        }
        writeln!(f, "next:")?;
        if self.assets.failed.total > 0 {
            writeln!(
                f,
                "  - restore the failed assets in the archive, then run the same command with \
                 `--resume {}` (committed documents are not written again)",
                self.job
            )?;
            writeln!(
                f,
                "  - or run it with `--resume {} --allow-failing-assets` to finish without them",
                self.job
            )?;
        }
        if self.system_documents.has_definitions() {
            writeln!(
                f,
                "  - Check for version documents written without their definitions. \
                 Resuming with this version cannot restore release or variant definitions."
            )?;
        }
        Ok(())
    }
}

/// `label: <total>, first: <ids>` when `sampled` holds any.
pub(super) fn sampled_line<T: fmt::Display>(
    f: &mut fmt::Formatter<'_>,
    label: &str,
    sampled: &Sampled<T>,
) -> fmt::Result {
    if sampled.total == 0 {
        return Ok(());
    }
    write!(f, "{label}: {}, first:", sampled.total)?;
    for item in &sampled.first {
        write!(f, " {item}")?;
    }
    writeln!(f)
}

pub(super) fn system_lines(
    system: &SystemDocumentTotals,
    f: &mut fmt::Formatter<'_>,
    definition_label: &str,
) -> fmt::Result {
    if !system.skipped.is_empty() || system.skipped_other_prefixes > 0 {
        write!(
            f,
            "system documents skipped ({} imports them):",
            ShapingOption::AllowSystemDocuments.flag()
        )?;
        for (prefix, count) in &system.skipped {
            write!(f, " {prefix}: {count};")?;
        }
        if system.skipped_other_prefixes > 0 {
            write!(f, " other prefixes: {};", system.skipped_other_prefixes)?;
        }
        writeln!(f)?;
    }
    sampled_line(
        f,
        &format!("system.group documents not imported ({PROJECTED_GROUPS_HINT})"),
        &system.projected,
    )?;
    sampled_line(f, definition_label, &system.definitions_not_imported)?;
    sampled_line(f, "scheduled releases", &system.scheduled_releases)?;
    if system.scheduled_releases.total > 0 {
        writeln!(
            f,
            "Scheduling locks version writes. Finish content, asset and reference writes before scheduling."
        )?;
    }
    Ok(())
}
