//! Opening listen-before-export bootstrap stream orchestration for
//! [`super::MirrorRuntime`].

use liberty_assets::BlobStore;
use liberty_store::MirrorConfigRow;

use super::MirrorRuntime;
use crate::mirror::MirrorError;
use crate::mirror::baseline::import_baseline;
use crate::mirror::sse::{DecodedEvent, SseReader};

impl<B: BlobStore> MirrorRuntime<B> {
    pub(super) async fn bootstrap(
        &self,
        cfg_row: MirrorConfigRow,
        wipe: bool,
    ) -> Result<(SseReader, bool), MirrorError> {
        self.store
            .start_mirror_bootstrap(&self.ds, &cfg_row, wipe)
            .await?;
        let res = async {
            let (sse, export_body) = self.open_bootstrap_streams().await?;
            self.finish_bootstrap_streams(sse, export_body).await
        }
        .await;
        if let Err(ref err) = res {
            self.record_failure(err).await;
        }
        res
    }

    pub(in crate::mirror) async fn open_bootstrap_streams(
        &self,
    ) -> Result<(SseReader, hyper::body::Incoming), MirrorError> {
        let mut sse = self.open_listener(None).await?;
        match sse.next_event().await? {
            Some(DecodedEvent::Welcome) => {}
            Some(DecodedEvent::Disconnect) | None => {
                return Err(MirrorError::closed_before_handshake());
            }
            Some(_) => {
                return Err(MirrorError::Protocol(
                    "expected initial welcome on listen stream",
                ));
            }
        }
        let export_body = self
            .client
            .open_export(&self.config.api_version, &self.config.source_dataset)
            .await?;
        Ok((sse, export_body))
    }

    pub(in crate::mirror) async fn finish_bootstrap_streams(
        &self,
        sse: SseReader,
        export_body: hyper::body::Incoming,
    ) -> Result<(SseReader, bool), MirrorError> {
        let (mut sse, baseline) = import_baseline(
            &self.store,
            &self.ds,
            &self.asset_syncer,
            export_body,
            sse,
            self.config.limits.import,
            self.config.idle_timeout,
        )
        .await?;
        self.store.finalize_mirror_baseline_log(&self.ds).await?;
        let allow_overlap = self
            .drain_bootstrap_overlap(&mut sse, baseline.buffered_events)
            .await?;
        self.store.finish_mirror_baseline(&self.ds).await?;
        tracing::info!(
            dataset = %self.ds.scope,
            documents = baseline.documents,
            assets = baseline.assets,
            "mirror baseline complete; entering continuous streaming"
        );
        Ok((sse, allow_overlap))
    }
}
