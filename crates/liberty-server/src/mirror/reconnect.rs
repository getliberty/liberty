//! Reconnect, resume handshake (`Last-Event-ID` + `welcomeback`), and
//! quiet-baseline re-bootstrap recovery for [`MirrorRuntime`].

use liberty_assets::BlobStore;
use liberty_store::{MirrorConfigRow, MirrorStateRow, MirrorStatus};
use tokio::sync::watch;

use super::MirrorError;
use super::attempts::Attempts;
use super::engine::MirrorRuntime;
use super::sse::{DecodedEvent, SseReader, max_sse_envelope_bytes};

impl<B: BlobStore> MirrorRuntime<B> {
    /// Reconnects with exponential backoff using `mirror_state.last_event_id`,
    /// or safely re-bootstraps when disconnected after a quiet baseline
    /// (`last_event_id == None`). Re-checks `mirror_state` on every iteration
    /// so an externally promoted replica stops reconnecting immediately.
    /// [`MirrorError::GaveUp`] when a `--once` run has no attempt left.
    /// Returns `Ok(None)` when graceful shutdown fires during backoff.
    pub(super) async fn reconnect(
        &self,
        shutdown: &mut watch::Receiver<bool>,
        attempts: &mut Attempts,
    ) -> Result<Option<(SseReader, bool)>, MirrorError> {
        loop {
            // Checked before the wait too: a promoted replica stops at once.
            if let Err(err) = self.load_reconnect_state().await
                && !err.is_transient()
            {
                return Err(err);
            }
            let Some(delay) = attempts.next_delay() else {
                return Err(MirrorError::GaveUp);
            };
            tracing::info!(dataset = %self.ds.scope, ?delay, "reconnecting mirror stream");
            tokio::select! {
                biased;
                _ = shutdown.changed() => return Ok(None),
                () = tokio::time::sleep(delay) => {}
            }
            match self.reopen().await {
                Ok(Reopened::Resumed(sse, allow_overlap)) => {
                    return Ok(Some((sse, allow_overlap)));
                }
                Ok(Reopened::Rebootstrap(sse, export_body)) => {
                    // Once `start_mirror_rebootstrap` wipes dataset content and enters
                    // `bootstrapping`, any subsequent error (even transient) MUST fail
                    // closed immediately so `run_mirror_leased` persists `state = 'failed'`
                    // with the real `last_error` category instead of looping into `StateRefused`.
                    self.store
                        .start_mirror_rebootstrap(&self.ds, &self.config_row())
                        .await?;
                    return self
                        .finish_bootstrap_streams(sse, export_body)
                        .await
                        .map(Some);
                }
                Err(err) if err.is_transient() => self.note_transient(&err).await,
                Err(err) => return Err(err),
            }
        }
    }

    /// One attempt at the source: from the committed cursor, or a quiet
    /// baseline's opening streams. Changes nothing stored.
    async fn reopen(&self) -> Result<Reopened, MirrorError> {
        let row = self.load_reconnect_state().await?;
        if let Some(cursor) = row.last_event_id.as_deref() {
            let sse = self.open_resumed_stream(cursor).await?;
            return Ok(Reopened::Resumed(sse, row.transactions_synced == 0));
        }
        let (sse, export_body) = self.open_bootstrap_streams().await?;
        Ok(Reopened::Rebootstrap(sse, export_body))
    }

    async fn load_reconnect_state(&self) -> Result<MirrorStateRow, MirrorError> {
        let Some(row) = self.store.mirror_state(&self.ds).await? else {
            return Err(MirrorError::StateRefused("mirror was promoted externally"));
        };
        match row.state {
            MirrorStatus::Failed => Err(MirrorError::StateRefused(
                "mirror is in failed state; run with --rebaseline to rebuild",
            )),
            MirrorStatus::Bootstrapping => Err(MirrorError::StateRefused(
                "previous bootstrap did not finish; run with --rebaseline to rebuild",
            )),
            MirrorStatus::Streaming | MirrorStatus::Paused => Ok(row),
        }
    }

    pub(super) async fn rebootstrap_streams(
        &self,
        cfg_row: &MirrorConfigRow,
    ) -> Result<(SseReader, bool), MirrorError> {
        let (sse, export_body) = match self.open_bootstrap_streams().await {
            Ok(streams) => streams,
            Err(err) => {
                if !err.is_transient() {
                    self.record_failure(&err).await;
                }
                return Err(err);
            }
        };
        self.store
            .start_mirror_rebootstrap(&self.ds, cfg_row)
            .await?;
        let res = self.finish_bootstrap_streams(sse, export_body).await;
        if let Err(ref err) = res {
            self.record_failure(err).await;
        }
        res
    }

    /// A new listener, after `cursor` when given; nothing is read yet.
    pub(super) async fn open_listener(
        &self,
        cursor: Option<&str>,
    ) -> Result<SseReader, MirrorError> {
        let body = self
            .client
            .open_listen(
                &self.config.api_version,
                &self.config.source_dataset,
                cursor,
            )
            .await?;
        Ok(SseReader::new(
            body,
            max_sse_envelope_bytes(self.config.limits.import.max_document_bytes),
            self.config.idle_timeout,
        ))
    }

    pub(super) async fn open_resumed_stream(&self, cursor: &str) -> Result<SseReader, MirrorError> {
        let mut sse = self.open_listener(Some(cursor)).await?;
        match sse.next_event().await? {
            Some(DecodedEvent::Welcomeback) => Ok(sse),
            Some(DecodedEvent::Welcome) => Err(MirrorError::ResumeRefused(
                "source answered welcome instead of welcomeback",
            )),
            Some(DecodedEvent::Reset | DecodedEvent::ChannelError) => Err(
                MirrorError::ResumeRefused("source answered reset/channelError on resume"),
            ),
            Some(DecodedEvent::Disconnect) | None => Err(MirrorError::closed_before_handshake()),
            Some(DecodedEvent::Mutation { .. }) => {
                Err(MirrorError::ResumeRefused("unexpected resume handshake"))
            }
        }
    }
}

/// What [`MirrorRuntime::reopen`] opened.
enum Reopened {
    /// The stream after the committed cursor; whether overlap is allowed.
    Resumed(SseReader, bool),
    /// A quiet baseline's listener and export: it is taken again.
    Rebootstrap(SseReader, hyper::body::Incoming),
}
