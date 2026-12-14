//! `liberty import <source> --project <p> --dataset <d>`: a `sanity
//! dataset export` archive (`.tar.gz`, its extracted directory, or an
//! NDJSON file) into a dataset, through `liberty-import`'s pipeline. The
//! dataset is created only on a new import, private unless `--acl-mode` names a
//! mode; an existing dataset's mode is never changed. The project must
//! exist (Q9).
//!
//! Flags mirror `sanity dataset import` where the meaning is the same
//! (`--replace`, `--missing`, `--allow-failing-assets`,
//! `--allow-system-documents`, `--skip-cross-dataset-references`,
//! `--asset-concurrency`); `--resume <job>`, `--rehash-mismatched-assets` and
//! `--acl-mode` (parsed as `liberty seed`'s, by `AclMode`) are this
//! command's own. Wiring only: the database and asset storage
//! flags are `serve`'s (`DatabaseConfig`, `AssetStorageFlags`). Like `seed`,
//! it connects with operator credentials and bypasses HTTP authorization.
//!
//! The report goes to stdout; the exit code is non-zero when the report
//! failed (it names the job and the next command).
//!
//! - `check`: offline archive inspection, without provisioning or credentials.
//! - `progress`: opt-in OTLP export around the command. Diagnostics stay on stderr.

mod check;
mod progress;

pub(crate) use check::Check;
pub(crate) use progress::run;

use std::io::Write as _;
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Context as _;
use clap::Args;
use liberty_assets::{
    ComputePool, ObjectStoreBlobs, StoreAssetCatalog, StoreAssetDocuments, UploadService,
};
use liberty_core::{AclMode, DatasetName, DatasetScope, Limits, ProjectId};
use liberty_import::{
    ArchiveReader, CrossDatasetReferences, FailingAssets, ImportOptions, MismatchedAssets,
    SystemDocuments, import_archive, prepare_dataset, upload_limits,
};
use liberty_store::{ImportJobId, ImportMode, Store};
use liberty_wire::hosts::SANITY_CDN_SUFFIXES;

use crate::config::{AssetStorage, AssetStorageFlags, TelemetryFlags};
use crate::database::DatabaseConfig;
use crate::runtime::Threads;

type Uploads = UploadService<ObjectStoreBlobs, StoreAssetCatalog, StoreAssetDocuments>;

/// Flags of `liberty import`.
#[derive(Debug, Clone, PartialEq, Args)]
pub(crate) struct ImportConfig {
    /// The export: a `.tar.gz` from `sanity dataset export`, its extracted
    /// directory, or an NDJSON file.
    pub(crate) source: PathBuf,
    /// The project (must exist).
    #[arg(long)]
    pub(crate) project: ProjectId,
    /// The dataset (created when missing for new imports only).
    #[arg(long)]
    pub(crate) dataset: DatasetName,
    /// Access mode for a new dataset (private by default, public or custom).
    /// An existing dataset keeps its mode. A different explicit mode
    /// stops the import before writing, including on resume.
    #[arg(long)]
    pub(crate) acl_mode: Option<AclMode>,
    /// Resume a stopped job in its original project and dataset.
    #[arg(long)]
    pub(crate) resume: Option<ImportJobId>,
    /// What happens to existing ids.
    #[command(flatten)]
    pub(crate) mode: ModeFlags,
    /// Which documents are imported, and how.
    #[command(flatten)]
    pub(crate) documents: DocumentFlags,
    /// How assets are imported.
    #[command(flatten)]
    pub(crate) asset_import: AssetImportFlags,
    /// Where asset bytes go.
    #[command(flatten)]
    pub(crate) assets: AssetStorageFlags,
    /// Where import telemetry is exported.
    #[command(flatten)]
    pub(crate) telemetry: TelemetryFlags,
    /// The database.
    #[command(flatten)]
    pub(crate) database: DatabaseConfig,
}

/// What a document whose `_id` exists does (the CLI's operation flags).
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub(crate) struct ModeFlags {
    /// Replace documents whose `_id` exists (`createOrReplace`).
    #[arg(long, conflicts_with = "missing")]
    pub(crate) replace: bool,
    /// Leave documents whose `_id` exists, and count them (`createIfNotExists`).
    #[arg(long)]
    pub(crate) missing: bool,
}

/// Which documents are imported, and how their references are cleaned.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub(crate) struct DocumentFlags {
    /// Import `_.` system documents instead of skipping them.
    #[arg(long)]
    pub(crate) allow_system_documents: bool,
    /// Remove references to other datasets instead of keeping them.
    #[arg(long)]
    pub(crate) skip_cross_dataset_references: bool,
}

/// How the archive's assets are imported.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub(crate) struct AssetImportFlags {
    /// Finish the import when assets fail; each failure is still reported.
    #[arg(long)]
    pub(crate) allow_failing_assets: bool,
    /// Asset uploads in flight (default: two per core).
    #[arg(long)]
    pub(crate) asset_concurrency: Option<NonZeroUsize>,
    /// Import an asset whose bytes hash to another id than the export names
    /// under the id of its bytes, rewriting the references to it.
    #[arg(long)]
    pub(crate) rehash_mismatched_assets: bool,
}

/// Runs `liberty import`; prints the report to stdout.
async fn execute(
    config: ImportConfig,
    progress: Option<Arc<dyn liberty_import::ImportProgress>>,
    threads: Threads,
) -> anyhow::Result<liberty_import::ImportStatus> {
    threads.log();
    let store = config.database.connect().await?;
    store
        .ensure_migrated()
        .await
        .context("the database schema is not current; run `liberty migrate`")?;
    let scope = DatasetScope {
        project: config.project.clone(),
        dataset: config.dataset.clone(),
    };
    let cores = threads.plan.cpus;
    let mut options = config.options(cores);
    options.progress = progress;
    let (path, limits) = (config.source.clone(), options.limits);
    // Open the archive before the dataset is created: a wrong path creates
    // nothing. The first read takes this reader; a rehash import reopens.
    let opened = ArchiveReader::open(&path, limits)
        .with_context(|| format!("opening {}", path.display()))?;
    let first = std::sync::Mutex::new(Some(opened));
    let open = move || {
        let taken = first
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        taken.map_or_else(|| ArchiveReader::open(&path, limits), Ok)
    };
    let target = prepare_dataset(&store, &scope, config.acl_mode.into(), options.resume).await?;
    writeln!(std::io::stdout(), "{target}").context("printing the target dataset")?;
    let ds = target.handle;
    let uploads = connect_uploads(&store, &config.assets, cores).await?;
    let report = import_archive(&store, uploads.as_ref(), &ds, open, &options)
        .await
        .with_context(|| format!("importing {} into {scope}", config.source.display()))?;
    writeln!(std::io::stdout().lock(), "{report}").context("printing the import report")?;
    Ok(report.status)
}

impl ImportConfig {
    /// The pipeline's options from the flags.
    fn options(&self, cores: NonZeroUsize) -> ImportOptions {
        let mode = match (self.mode.replace, self.mode.missing) {
            (true, _) => ImportMode::CreateOrReplace,
            (false, true) => ImportMode::CreateIfNotExists,
            (false, false) => ImportMode::Create,
        };
        let assets = &self.asset_import;
        let concurrency = assets
            .asset_concurrency
            .unwrap_or_else(|| Limits::DEFAULT.import.asset_concurrency.resolve(cores));
        let mut options = ImportOptions::new(mode, concurrency, SANITY_CDN_SUFFIXES);
        options.resume = self.resume;
        if assets.allow_failing_assets {
            options.failing_assets = FailingAssets::Allow;
        }
        if assets.rehash_mismatched_assets {
            options.mismatched_assets = MismatchedAssets::Rehash;
        }
        if self.documents.allow_system_documents {
            options.system_documents = SystemDocuments::Import;
        }
        if self.documents.skip_cross_dataset_references {
            options.cross_dataset_references = CrossDatasetReferences::Skip;
        }
        options
    }
}

/// The upload path over the configured blob store, or `None` when no
/// asset storage is configured (the import then refuses its first asset).
async fn connect_uploads(
    store: &Store,
    flags: &AssetStorageFlags,
    cores: NonZeroUsize,
) -> anyhow::Result<Option<Uploads>> {
    let Some(AssetStorage { blob, cdn }) = flags.storage()? else {
        return Ok(None);
    };
    // The import's own upload memory: one largest image (Q12).
    let limits = upload_limits(&Limits::DEFAULT);
    let blobs = blob
        .connect(limits.assets.blob)
        .await
        .context("cannot connect the blob store (LIBERTY_BLOB_URL)")?;
    let pool = ComputePool::new(&limits, cores).context("the asset compute pool")?;
    let uploads = UploadService::new(
        blobs,
        StoreAssetCatalog::new(store.clone()),
        StoreAssetDocuments::new(store.clone()),
        Arc::new(pool),
        cdn,
        limits,
    )
    .context("the asset upload memory")?;
    Ok(Some(uploads))
}

#[cfg(test)]
mod tests {
    use clap::{Args as _, Command, FromArgMatches as _};
    use liberty_import::ShapingOption;

    use super::ImportConfig;

    #[test]
    fn the_access_mode_is_not_a_shaping_option() {
        let args = [
            "import",
            "archive",
            "--project",
            "p1",
            "--dataset",
            "moving",
            "--database-url",
            "postgres://localhost/test",
        ];
        for extra in [
            &[][..],
            &["--acl-mode", "private"],
            &["--acl-mode", "public"],
        ] {
            let matches = ImportConfig::augment_args(Command::new("import"))
                .try_get_matches_from(args.into_iter().chain(extra.iter().copied()))
                .unwrap();
            let config = ImportConfig::from_arg_matches(&matches).unwrap();
            let options = config.options(std::num::NonZeroUsize::MIN);
            assert!(options.shaping().names().is_empty(), "{extra:?}");
        }
    }

    /// The flag each reshaping option names in messages is one clap
    /// derives for `liberty import`: one checked home for the spelling.
    #[test]
    fn every_shaping_option_is_an_import_flag() {
        let command = ImportConfig::augment_args(Command::new("import"));
        let longs: Vec<String> = command
            .get_arguments()
            .filter_map(|arg| arg.get_long().map(|long| format!("--{long}")))
            .collect();
        for option in ShapingOption::ALL {
            assert!(
                longs.iter().any(|long| long == option.flag()),
                "{option:?}: `{}` is not a flag of `liberty import` ({longs:?})",
                option.flag()
            );
        }
    }
}
