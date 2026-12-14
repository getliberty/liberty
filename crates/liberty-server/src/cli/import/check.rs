//! Offline archive inspection. Never constructs a database or upload client.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::Context as _;
use clap::Args;
use liberty_core::Limits;
use liberty_import::{ArchiveReader, InventorySources, check_archive_with_inventory};
use liberty_wire::hosts::SANITY_CDN_SUFFIXES;

/// Inputs to `liberty import-check`.
#[derive(Debug, Args)]
pub(crate) struct Check {
    /// Archive, extracted export directory or NDJSON file.
    source: PathBuf,
    /// Source image and file inventory, one JSON object with an _id per line.
    #[arg(long)]
    asset_inventory: Option<PathBuf>,
    /// Content NDJSON with _id, _type and _rev. Include drafts and versions, exclude system and asset documents.
    #[arg(long)]
    document_inventory: Option<PathBuf>,
}

impl Check {
    pub(crate) async fn run(self) -> anyhow::Result<ExitCode> {
        let open = |path: &Path| {
            ArchiveReader::open(path, Limits::DEFAULT.import)
                .with_context(|| format!("opening {}", path.display()))
        };
        let reader = open(&self.source)?;
        let inventory = InventorySources {
            assets: self.asset_inventory.as_deref().map(open).transpose()?,
            documents: self.document_inventory.as_deref().map(open).transpose()?,
        };
        let report = check_archive_with_inventory(reader, SANITY_CDN_SUFFIXES, inventory)
            .await
            .with_context(|| format!("checking {}", self.source.display()))?;
        writeln!(std::io::stdout().lock(), "{report}").context("printing the archive check")?;
        Ok(if report.has_blockers() {
            ExitCode::FAILURE
        } else {
            ExitCode::SUCCESS
        })
    }
}
