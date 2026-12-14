//! CLI handlers for `liberty shadow mirror`, `status`, and `promote`.
//! `status` and `promote` route through `liberty-manage`'s `dataset.mirror.*`
//! catalog commands so CLI, HTTP, MCP, and Console share one authorization,
//! confirmation, and audit pipeline.

use std::io::Write as _;

use anyhow::{Context as _, bail};
use clap::Args;
use liberty_assets::ObjectStoreBlobs;
use liberty_core::{DatasetName, DatasetScope, Limits, ProjectId};
use liberty_manage::{Confirm, datasets};
use tokio::sync::watch;
use zeroize::Zeroizing;

use crate::cli::operator;
use crate::config::{AssetStorage, AssetStorageFlags};
use crate::database::DatabaseConfig;
use crate::mirror::{
    AssetSyncMode, DEFAULT_API_VERSION, MirrorConfig, MirrorRunMode, SOURCE_TOKEN_ENV, SourceToken,
    run_mirror,
};
use crate::shutdown;

#[derive(Debug, Args)]
#[expect(clippy::struct_excessive_bools, reason = "clap CLI flags")]
pub(crate) struct Mirror {
    /// Target Liberty project id (must exist).
    #[arg(long)]
    project: ProjectId,
    /// Target Liberty dataset name (must exist).
    #[arg(long)]
    dataset: DatasetName,
    /// Source Content Lake base URL (HTTPS required unless --allow-loopback).
    #[arg(long)]
    source_url: String,
    /// Optional source CDN base URL for asset downloads (origin allowlist).
    #[arg(long)]
    source_cdn_url: Option<String>,
    /// Source dataset name to mirror from.
    #[arg(long)]
    source_dataset: DatasetName,
    /// Pinned Content Lake API version for source requests.
    #[arg(long, default_value = DEFAULT_API_VERSION)]
    source_api_version: String,
    /// Allow plain HTTP and loopback addresses (127.0.0.0/8, `::1`) for local testing.
    #[arg(long)]
    allow_loopback: bool,
    /// Wipe existing mirrored documents/checkpoint and run a fresh baseline bootstrap.
    #[arg(long)]
    rebaseline: bool,
    /// Sync documents only without downloading asset binaries.
    #[arg(long)]
    skip_assets: bool,
    /// Sync baseline / catch up until idle and exit cleanly (`state = 'paused'`).
    #[arg(long)]
    once: bool,
    /// Where mirrored asset binaries are stored.
    #[command(flatten)]
    assets: AssetStorageFlags,
    /// Target database connection.
    #[command(flatten)]
    database: DatabaseConfig,
}

#[derive(Debug, Args)]
pub(crate) struct Status {
    /// Target project id.
    #[arg(long)]
    project: ProjectId,
    /// Target dataset name.
    #[arg(long)]
    dataset: DatasetName,
    /// Target database connection.
    #[command(flatten)]
    database: DatabaseConfig,
}

#[derive(Debug, Args)]
pub(crate) struct Promote {
    /// Target project id.
    #[arg(long)]
    project: ProjectId,
    /// Target dataset name.
    #[arg(long)]
    dataset: DatasetName,
    /// Confirm cutover by typing `<project>/<dataset>`.
    #[arg(long)]
    confirm: String,
    /// Allow promoting a mirror currently in `failed` or `bootstrapping` state.
    #[arg(long)]
    force: bool,
    /// Target database connection.
    #[command(flatten)]
    database: DatabaseConfig,
}

pub(super) async fn run_mirror_cli(args: Mirror) -> anyhow::Result<()> {
    let mut signals = shutdown::install()?;
    let store = operator::connect(&args.database).await?;
    let scope = DatasetScope {
        project: args.project.clone(),
        dataset: args.dataset.clone(),
    };
    let ds = store
        .dataset(&scope)
        .await
        .with_context(|| format!("resolving target dataset {scope}"))?;
    let blobs = connect_blobs(&args.assets).await?;
    let config = build_mirror_config(args)?;
    let (tx, rx) = watch::channel(false);
    let signal_task = tokio::spawn(async move {
        signals.received().await;
        if tx.send(true).is_err() {
            tracing::debug!("mirror already stopped before shutdown signal arrived");
        }
    });
    let report = run_mirror(store, blobs, ds, config, rx).await;
    signal_task.abort();
    let report = report?;
    writeln!(
        std::io::stdout().lock(),
        "Mirror {scope} stopped cleanly ({}): {} documents, {} transactions, {} assets synced.",
        report.state,
        report.documents_synced,
        report.transactions_synced,
        report.assets_synced,
    )?;
    Ok(())
}

fn build_mirror_config(args: Mirror) -> anyhow::Result<MirrorConfig> {
    let token = match std::env::var(SOURCE_TOKEN_ENV) {
        Ok(raw) => {
            let raw = Zeroizing::new(raw);
            SourceToken::new(&raw)
        }
        Err(std::env::VarError::NotPresent) => None,
        Err(std::env::VarError::NotUnicode(_)) => {
            bail!("{SOURCE_TOKEN_ENV} must be valid UTF-8");
        }
    };
    Ok(MirrorConfig {
        source_url: args.source_url,
        source_cdn_url: args.source_cdn_url,
        source_dataset: args.source_dataset,
        api_version: args.source_api_version,
        token,
        allow_loopback: args.allow_loopback,
        rebaseline: args.rebaseline,
        asset_sync: if args.skip_assets {
            AssetSyncMode::Skip
        } else {
            AssetSyncMode::VerifyAndStore
        },
        run_mode: if args.once {
            MirrorRunMode::Once {
                idle_drain: MirrorConfig::DEFAULT_ONCE_IDLE_DRAIN,
            }
        } else {
            MirrorRunMode::Continuous
        },
        limits: Box::new(Limits::DEFAULT),
        connect_timeout: MirrorConfig::DEFAULT_CONNECT_TIMEOUT,
        idle_timeout: MirrorConfig::DEFAULT_IDLE_TIMEOUT,
    })
}

pub(super) async fn run_status_cli(args: Status) -> anyhow::Result<()> {
    let store = operator::connect(&args.database).await?;
    let scope = DatasetScope {
        project: args.project.clone(),
        dataset: args.dataset.clone(),
    };
    let info = operator::apply(
        &store,
        datasets::MirrorStatus {
            project: args.project,
            dataset: args.dataset,
        },
        None,
    )
    .await?;
    let mut out = std::io::stdout().lock();
    let Some(info) = info else {
        writeln!(out, "Dataset {scope} is not mirrored (writable).")?;
        return Ok(());
    };
    writeln!(out, "Dataset: {scope}")?;
    writeln!(out, "State: {:?}", info.state)?;
    writeln!(
        out,
        "Source: {} (dataset: {}, api: {})",
        info.source_url, info.source_dataset, info.api_version
    )?;
    writeln!(
        out,
        "Cursor: {}",
        if info.has_cursor { "present" } else { "absent" }
    )?;
    if let Some(txn) = info.last_transaction_id {
        writeln!(out, "Last transaction: {txn}")?;
    }
    writeln!(
        out,
        "Synced: {} documents, {} transactions, {} assets",
        info.documents_synced, info.transactions_synced, info.assets_synced
    )?;
    writeln!(
        out,
        "Last synced: {}",
        info.last_synced_at.as_deref().unwrap_or("never")
    )?;
    if let Some(err) = info.last_error {
        writeln!(out, "Last error: {err}")?;
    }
    Ok(())
}

pub(super) async fn run_promote_cli(args: Promote) -> anyhow::Result<()> {
    let expected = format!("{}/{}", args.project, args.dataset);
    if args.confirm != expected {
        bail!("confirmation mismatch: pass --confirm {expected} to promote this mirror replica");
    }
    let store = operator::connect(&args.database).await?;
    let promoted = operator::apply(
        &store,
        datasets::MirrorPromote {
            project: args.project.clone(),
            dataset: args.dataset.clone(),
            force: args.force,
        },
        Some(Confirm::Typed(args.dataset.to_string())),
    )
    .await?;
    writeln!(
        std::io::stdout().lock(),
        "Promoted {}/{} to a writable dataset (previous state: {:?}, {} documents, {} transactions).",
        args.project,
        promoted.dataset,
        promoted.previous_state,
        promoted.documents_synced,
        promoted.transactions_synced,
    )?;
    Ok(())
}

async fn connect_blobs(flags: &AssetStorageFlags) -> anyhow::Result<Option<ObjectStoreBlobs>> {
    let Some(AssetStorage { blob, .. }) = flags.storage()? else {
        return Ok(None);
    };
    let blobs = blob
        .connect(Limits::DEFAULT.assets.blob)
        .await
        .context("cannot connect the blob store (LIBERTY_BLOB_URL)")?;
    Ok(Some(blobs))
}
