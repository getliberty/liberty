//! Reconnect, resume handshake (`Last-Event-ID` + `welcomeback`), quiet-baseline
//! re-bootstrap recovery, and steady-state SSE consumption loop for
//! [`MirrorRuntime`].

use liberty_assets::BlobStore;
use liberty_core::Retry;
use liberty_store::{
    MirrorApplyOutcome, MirrorConfigRow, MirrorStateRow, MirrorStatus, StoreError,
};
use tokio::sync::watch;

use super::engine::{LoopExit, MirrorRuntime};
use super::group::{CompletedGroup, TxnAccumulator};
use super::sse::{DecodedEvent, SseReader, max_sse_envelope_bytes};
use super::{MirrorError, MirrorRunMode};

impl<B: BlobStore> MirrorRuntime<B> {
    pub(super) async fn stream_loop(
        &self,
        sse: &mut SseReader,
        allow_overlap: &mut bool,
        shutdown: &mut watch::Receiver<bool>,
        retry: &mut Retry,
    ) -> Result<LoopExit, MirrorError> {
        let mut acc = TxnAccumulator::new(self.config.limits.import);
        loop {
            if *shutdown.borrow() && !acc.has_incomplete() {
                return Ok(LoopExit::Shutdown);
            }
            let next = match self.read_next(sse, shutdown, acc.has_incomplete()).await {
                NextStep::Exit(exit) => return Ok(exit),
                NextStep::Event(res) => res,
            };
            match next {
                Ok(Some(ev @ DecodedEvent::Mutation { .. })) => {
                    if self
                        .push_mutation_event(&mut acc, ev, allow_overlap)
                        .await?
                    {
                        retry.reset();
                    }
                }
                Ok(Some(DecodedEvent::Reset | DecodedEvent::ChannelError)) => {
                    return Err(MirrorError::ResumeRefused(
                        "source emitted reset/channelError",
                    ));
                }
                Ok(Some(DecodedEvent::Disconnect) | None) => {
                    if acc.has_incomplete() {
                        return Err(MirrorError::ResumeRefused("disconnected mid-transaction"));
                    }
                    return Ok(LoopExit::Reconnect);
                }
                Ok(Some(DecodedEvent::Welcome | DecodedEvent::Welcomeback)) => {
                    return Err(MirrorError::Protocol("unexpected handshake on open stream"));
                }
                Err(err) if err.is_transient() && !acc.has_incomplete() => {
                    tracing::warn!(dataset = %self.ds.scope, %err, "transient mirror stream error; reconnecting");
                    return Ok(LoopExit::Reconnect);
                }
                Err(err) => return Err(err),
            }
        }
    }

    async fn read_next(
        &self,
        sse: &mut SseReader,
        shutdown: &mut watch::Receiver<bool>,
        in_txn: bool,
    ) -> NextStep {
        if let MirrorRunMode::Once { idle_drain } = self.config.run_mode
            && !in_txn
        {
            tokio::select! {
                biased;
                _ = shutdown.changed() => NextStep::Exit(LoopExit::Shutdown),
                res = tokio::time::timeout(idle_drain, sse.next_event()) => {
                    match res {
                        Ok(event_res) => NextStep::Event(event_res),
                        Err(elapsed) => {
                            tracing::debug!(dataset = %self.ds.scope, %elapsed, "mirror --once idle drain elapsed");
                            NextStep::Exit(LoopExit::IdleOnce)
                        }
                    }
                }
            }
        } else {
            tokio::select! {
                biased;
                _ = shutdown.changed(), if !in_txn => NextStep::Exit(LoopExit::Shutdown),
                event_res = sse.next_event() => NextStep::Event(event_res),
            }
        }
    }

    /// Reconnects with exponential backoff using `mirror_state.last_event_id`,
    /// or safely re-bootstraps when disconnected after a quiet baseline
    /// (`last_event_id == None`). Re-checks `mirror_state` on every iteration
    /// so an externally promoted replica stops reconnecting immediately.
    /// Returns `Ok(None)` when graceful shutdown fires during backoff.
    pub(super) async fn reconnect(
        &self,
        shutdown: &mut watch::Receiver<bool>,
        retry: &mut Retry,
    ) -> Result<Option<(SseReader, bool)>, MirrorError> {
        loop {
            self.load_reconnect_state().await?;
            let delay = retry.next_delay();
            tracing::info!(dataset = %self.ds.scope, ?delay, "reconnecting mirror stream");
            tokio::select! {
                biased;
                _ = shutdown.changed() => return Ok(None),
                () = tokio::time::sleep(delay) => {}
            }
            let row = self.load_reconnect_state().await?;
            let allow_overlap = row.transactions_synced == 0;
            match row.last_event_id.as_deref() {
                Some(cursor) => match self.open_resumed_stream(cursor).await {
                    Ok(sse) => return Ok(Some((sse, allow_overlap))),
                    Err(err) if err.is_transient() => {
                        tracing::warn!(dataset = %self.ds.scope, %err, "mirror reconnect attempt failed; retrying");
                    }
                    Err(err) => return Err(err),
                },
                None => match self.open_bootstrap_streams().await {
                    Ok((sse, export_body)) => {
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
                    Err(err) if err.is_transient() => {
                        tracing::warn!(dataset = %self.ds.scope, %err, "mirror reconnect rebootstrap open failed; retrying");
                    }
                    Err(err) => return Err(err),
                },
            }
        }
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

    pub(super) async fn open_resumed_stream(&self, cursor: &str) -> Result<SseReader, MirrorError> {
        let body = self
            .client
            .open_listen(
                &self.config.api_version,
                &self.config.source_dataset,
                Some(cursor),
            )
            .await?;
        let mut sse = SseReader::new(
            body,
            max_sse_envelope_bytes(self.config.limits.import.max_document_bytes),
            self.config.idle_timeout,
        );
        match sse.next_event().await? {
            Some(DecodedEvent::Welcomeback) => Ok(sse),
            Some(DecodedEvent::Welcome) => Err(MirrorError::ResumeRefused(
                "source answered welcome instead of welcomeback",
            )),
            Some(DecodedEvent::Reset | DecodedEvent::ChannelError) => Err(
                MirrorError::ResumeRefused("source answered reset/channelError on resume"),
            ),
            _ => Err(MirrorError::ResumeRefused("unexpected resume handshake")),
        }
    }

    /// Drains buffered overlap events and any open multi-event transaction.
    /// Returns `true` if `allow_overlap` should remain enabled during initial
    /// post-EOF catch-up until the first non-overlapping transaction applies.
    pub(super) async fn drain_bootstrap_overlap(
        &self,
        sse: &mut SseReader,
        buffered: Vec<DecodedEvent>,
    ) -> Result<bool, MirrorError> {
        let mut acc = TxnAccumulator::new(self.config.limits.import);
        let mut allow_overlap = true;
        for event in buffered {
            self.push_mutation_event(&mut acc, event, &mut allow_overlap)
                .await?;
        }
        while acc.has_incomplete() {
            let Some(event) = sse.next_event().await? else {
                return Err(MirrorError::ResumeRefused(
                    "stream interrupted mid-transaction during overlap drain",
                ));
            };
            if !matches!(event, DecodedEvent::Mutation { .. }) {
                return Err(MirrorError::ResumeRefused(
                    "stream interrupted mid-transaction during overlap drain",
                ));
            }
            self.push_mutation_event(&mut acc, event, &mut allow_overlap)
                .await?;
        }
        Ok(allow_overlap)
    }

    async fn push_mutation_event(
        &self,
        acc: &mut TxnAccumulator,
        event: DecodedEvent,
        allow_overlap: &mut bool,
    ) -> Result<bool, MirrorError> {
        if let DecodedEvent::Mutation {
            event,
            payload_bytes,
        } = event
            && let Some(group) = acc.push(&event, payload_bytes)?
        {
            let outcome = self.commit_group(group, *allow_overlap).await?;
            if matches!(outcome, MirrorApplyOutcome::Applied { documents } if documents > 0) {
                *allow_overlap = false;
            }
            return Ok(true);
        }
        Ok(false)
    }

    pub(super) async fn commit_group(
        &self,
        group: CompletedGroup,
        allow_overlap: bool,
    ) -> Result<MirrorApplyOutcome, MirrorError> {
        let assets_synced = self.asset_syncer.sync_many(&group.assets).await?;
        let input = group.into_txn_input(assets_synced, allow_overlap);
        let outcome = self
            .store
            .apply_mirror_transaction(&self.ds, input)
            .await
            .map_err(|err| match err {
                StoreError::MirrorRevisionGap { .. } => MirrorError::RevisionGap,
                other => MirrorError::Store(other),
            })?;
        match outcome {
            MirrorApplyOutcome::Applied { documents } => {
                tracing::debug!(dataset = %self.ds.scope, documents, assets_synced, "mirror transaction committed");
            }
            MirrorApplyOutcome::OverlapSkipped => {
                tracing::debug!(dataset = %self.ds.scope, "mirror overlap transaction skipped");
            }
            MirrorApplyOutcome::AlreadyApplied => {
                tracing::debug!(dataset = %self.ds.scope, "mirror transaction already applied");
            }
        }
        Ok(outcome)
    }
}

enum NextStep {
    Exit(LoopExit),
    Event(Result<Option<DecodedEvent>, MirrorError>),
}
