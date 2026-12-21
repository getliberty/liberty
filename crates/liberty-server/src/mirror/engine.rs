//! Zero-gap live mirror engine: single-daemon lease, bootstrap (listen-before-export
//! with overlap drain), fail-closed resume (`Last-Event-ID` and `welcomeback`),
//! quiet-baseline recovery, auto-reconnect with exponential backoff (`attempts`),
//! and graceful shutdown with sequencer flush.
//!
//! Human review: daemon lease, atomic checkpointing, fail-closed continuity,
//! and reconnect loop.

mod bootstrap;

use liberty_assets::{BlobStore, StoreAssetCatalog};
use liberty_store::{DatasetHandle, MirrorConfigRow, MirrorStateRow, MirrorStatus, Store};
use tokio::sync::watch;

use super::assets::MirrorAssetSyncer;
use super::attempts::Attempts;
use super::client::SourceClient;
use super::sse::SseReader;
use super::{MirrorConfig, MirrorError, MirrorRunReport};

pub(super) struct MirrorRuntime<B: BlobStore> {
    pub(super) store: Store,
    pub(super) ds: DatasetHandle,
    pub(super) client: SourceClient,
    pub(super) asset_syncer: MirrorAssetSyncer<B>,
    pub(super) config: MirrorConfig,
}

pub(super) enum LoopExit {
    Shutdown,
    IdleOnce,
    Reconnect,
}

/// Runs the live mirror daemon against `ds` until shutdown (or idle drain when
/// `config.once` is set). Acquires a single-daemon session lease first so a
/// second concurrent daemon on `ds` fails immediately. Marks `state = 'failed'`
/// on any hard continuity/protocol/verification refusal and `'paused'` on
/// graceful stop.
pub(crate) async fn run_mirror<B: BlobStore>(
    store: Store,
    blobs: Option<B>,
    ds: DatasetHandle,
    config: MirrorConfig,
    shutdown: watch::Receiver<bool>,
) -> Result<MirrorRunReport, MirrorError> {
    let lease = store.acquire_mirror_lease(&ds).await?;
    let outcome = run_mirror_leased(store, blobs, ds, config, shutdown).await;
    match outcome {
        Ok(report) => {
            lease.release().await?;
            Ok(report)
        }
        Err(err) => {
            if let Err(release_err) = lease.release().await {
                tracing::warn!(%release_err, "failed to cleanly release mirror lease after error");
            }
            Err(err)
        }
    }
}

async fn run_mirror_leased<B: BlobStore>(
    store: Store,
    blobs: Option<B>,
    ds: DatasetHandle,
    config: MirrorConfig,
    mut shutdown: watch::Receiver<bool>,
) -> Result<MirrorRunReport, MirrorError> {
    let runtime = MirrorRuntime::new(store, blobs, ds, config)?;
    let (mut sse, mut allow_overlap) = runtime.initialize().await?;
    let mut attempts = Attempts::of(runtime.config.run_mode);
    loop {
        match runtime
            .stream_loop(&mut sse, &mut allow_overlap, &mut shutdown, &mut attempts)
            .await
        {
            Ok(LoopExit::Shutdown | LoopExit::IdleOnce) => {
                runtime.pause_cleanly().await?;
                return runtime.final_report().await;
            }
            Ok(LoopExit::Reconnect) => {
                match runtime.reconnect(&mut shutdown, &mut attempts).await {
                    Ok(Some((next_sse, next_overlap))) => {
                        sse = next_sse;
                        allow_overlap = next_overlap;
                    }
                    Ok(None) => {
                        runtime.pause_cleanly().await?;
                        return runtime.final_report().await;
                    }
                    Err(MirrorError::GaveUp) => {
                        runtime.pause_with_error().await?;
                        return Err(MirrorError::GaveUp);
                    }
                    Err(err) => {
                        runtime.record_failure(&err).await;
                        return Err(err);
                    }
                }
            }
            Err(err) => {
                runtime.record_failure(&err).await;
                return Err(err);
            }
        }
    }
}

impl<B: BlobStore> MirrorRuntime<B> {
    fn new(
        store: Store,
        blobs: Option<B>,
        ds: DatasetHandle,
        config: MirrorConfig,
    ) -> Result<Self, MirrorError> {
        let client = SourceClient::new(
            &config.source_url,
            config.source_cdn_url.as_deref(),
            config.token.clone(),
            config.allow_loopback,
            config.connect_timeout,
            config.idle_timeout,
        )?;
        let catalog = StoreAssetCatalog::new(store.clone());
        let asset_syncer = MirrorAssetSyncer::new(
            client.clone(),
            blobs,
            catalog,
            ds.scope.project.clone(),
            config.limits.clone(),
            config.asset_sync,
        );
        Ok(Self {
            store,
            ds,
            client,
            asset_syncer,
            config,
        })
    }
    pub(super) fn config_row(&self) -> MirrorConfigRow {
        MirrorConfigRow {
            source_url: self.client.sanitized_source_url(),
            source_dataset: self.config.source_dataset.as_str().to_owned(),
            api_version: self.config.api_version.clone(),
        }
    }

    async fn initialize(&self) -> Result<(SseReader, bool), MirrorError> {
        let cfg_row = self.config_row();
        let existing = self.store.mirror_state(&self.ds).await?;
        match (existing, self.config.rebaseline) {
            (Some(row), false) => self.resume_existing(row, &cfg_row).await,
            (existing, _) => {
                let wipe = existing.is_some() || self.config.rebaseline;
                self.bootstrap(cfg_row, wipe).await
            }
        }
    }

    async fn resume_existing(
        &self,
        row: MirrorStateRow,
        cfg: &MirrorConfigRow,
    ) -> Result<(SseReader, bool), MirrorError> {
        if row.source_url != cfg.source_url
            || row.source_dataset != cfg.source_dataset
            || row.api_version != cfg.api_version
        {
            return Err(MirrorError::StateRefused(
                "configured source differs from stored mirror_state; pass --rebaseline to switch",
            ));
        }
        match row.state {
            MirrorStatus::Failed => {
                return Err(MirrorError::StateRefused(
                    "mirror is in failed state; run with --rebaseline to rebuild",
                ));
            }
            MirrorStatus::Bootstrapping => {
                return Err(MirrorError::StateRefused(
                    "previous bootstrap did not finish; run with --rebaseline to rebuild",
                ));
            }
            MirrorStatus::Streaming | MirrorStatus::Paused => {}
        }
        let Some(cursor) = row.last_event_id else {
            tracing::info!(
                dataset = %self.ds.scope,
                "quiet baseline with no committed cursor; re-bootstrapping cleanly"
            );
            return self.rebootstrap_streams(cfg).await;
        };
        let res = self.open_resumed_stream(&cursor).await;
        if let Err(ref err) = res
            && !err.is_transient()
        {
            self.record_failure(err).await;
        }
        let sse = res?;
        self.store
            .set_mirror_status(&self.ds, MirrorStatus::Streaming, None)
            .await?;
        Ok((sse, row.transactions_synced == 0))
    }

    async fn pause_cleanly(&self) -> Result<(), MirrorError> {
        self.pause(|_| None).await
    }

    /// Pauses with the last error still shown: the next run goes on from
    /// the committed cursor.
    async fn pause_with_error(&self) -> Result<(), MirrorError> {
        self.pause(|row| row.last_error.as_deref()).await
    }

    async fn pause(
        &self,
        last_error: impl FnOnce(&MirrorStateRow) -> Option<&str>,
    ) -> Result<(), MirrorError> {
        self.store.flush_sequencer(&self.ds).await?;
        if let Some(row) = self.store.mirror_state(&self.ds).await?
            && !matches!(
                row.state,
                MirrorStatus::Failed | MirrorStatus::Bootstrapping
            )
        {
            self.store
                .set_mirror_status(&self.ds, MirrorStatus::Paused, last_error(&row))
                .await?;
        }
        Ok(())
    }

    pub(super) async fn record_failure(&self, err: &MirrorError) {
        if matches!(
            err,
            MirrorError::StateRefused(_)
                | MirrorError::Store(liberty_store::StoreError::MirrorNotActive(_))
        ) {
            return;
        }
        if let Err(store_err) = self
            .store
            .set_mirror_status(&self.ds, MirrorStatus::Failed, Some(err.safe_category()))
            .await
        {
            tracing::error!(dataset = %self.ds.scope, %store_err, "failed to persist mirror failure state");
        }
    }

    /// Logs a fault that is tried again and shows it as `last_error`, so a
    /// replica that keeps failing does not look healthy; the next applied
    /// transaction clears it. Best effort: the fault may be the database's.
    pub(super) async fn note_transient(&self, err: &MirrorError) {
        tracing::warn!(dataset = %self.ds.scope, %err, "transient mirror error; reconnecting");
        if let Err(store_err) = self
            .store
            .set_mirror_status(&self.ds, MirrorStatus::Streaming, Some(err.safe_category()))
            .await
        {
            tracing::debug!(dataset = %self.ds.scope, %store_err, "transient mirror error not recorded");
        }
    }

    async fn final_report(&self) -> Result<MirrorRunReport, MirrorError> {
        let row = self
            .store
            .mirror_state(&self.ds)
            .await?
            .ok_or(MirrorError::StateRefused(
                "mirror_state removed before exit",
            ))?;
        Ok(MirrorRunReport {
            state: row.state,
            documents_synced: row.documents_synced,
            transactions_synced: row.transactions_synced,
            assets_synced: row.assets_synced,
            last_transaction_id: row.last_transaction_id,
        })
    }
}
