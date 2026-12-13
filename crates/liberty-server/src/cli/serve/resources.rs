//! What `serve` runs within on this host: its limits, memory budgets and
//! threads ([`host_budgets`]), and the asset storage connected within them
//! ([`connect_assets`]).

use std::num::NonZeroUsize;

use anyhow::Context as _;
use liberty_assets::{GcPolicy, deleter_store};
use liberty_core::CheckedLimits;

use crate::background::BlobGcConfig;
use crate::config::{AssetStorage, Budgets, ConnectedAssets, FileLimit, ServeConfig};
use crate::host_memory::HostMemory;
use crate::runtime::Threads;

/// The limits `serve` runs with on this host, for the asset service when
/// `assets` runs, after raising the open-file limit their connection cap
/// is checked against; logged once, beside the `threads` the runtime was
/// built with.
pub(super) fn host_budgets(
    config: &ServeConfig,
    assets: bool,
    threads: &Threads,
) -> anyhow::Result<Budgets> {
    let files = FileLimit::raise().context("cannot raise the open-file limit (RLIMIT_NOFILE)")?;
    let budgets = config
        .budgets(files, HostMemory::detect(), assets)
        .context("invalid configuration")?;
    budgets.log();
    threads.log();
    Ok(budgets)
}

/// Connects asset storage when it is configured: the blob store uploads
/// and the asset CDN use, sized for the `cores` the thread plan counts
/// (`runtime`), and the blob GC's
/// deleter over the same store (`deleter_store`: the same in-process store,
/// or a second client with the GC's deadlines), within `limits`.
pub(super) async fn connect_assets(
    storage: Option<AssetStorage>,
    limits: &CheckedLimits,
    cores: NonZeroUsize,
) -> anyhow::Result<(Option<ConnectedAssets>, Option<BlobGcConfig>)> {
    let Some(AssetStorage { blob, cdn }) = storage else {
        return Ok((None, None));
    };
    let policy = GcPolicy::from_limits(limits);
    let blobs = blob
        .connect(limits.assets.blob)
        .await
        .context("cannot connect the blob store (LIBERTY_BLOB_URL)")?;
    let deleter = deleter_store(&blob, &blobs, limits)
        .await
        .context("cannot connect the blob GC deleter store (LIBERTY_BLOB_URL)")?;
    let assets = ConnectedAssets { blobs, cdn, cores };
    let gc = BlobGcConfig {
        blobs: deleter,
        policy,
    };
    Ok((Some(assets), Some(gc)))
}
