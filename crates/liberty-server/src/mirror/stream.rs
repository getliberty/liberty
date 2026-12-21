//! The open listener of a [`MirrorRuntime`]: overlap drain after a baseline,
//! the steady-state consumption loop, and the atomic commit of each
//! transaction group with its cursor.

use liberty_assets::BlobStore;
use liberty_store::{MirrorApplyOutcome, StoreError};
use tokio::sync::watch;

use super::attempts::Attempts;
use super::engine::{LoopExit, MirrorRuntime};
use super::group::{CompletedGroup, TxnAccumulator};
use super::sse::{DecodedEvent, SseReader};
use super::{MirrorError, MirrorRunMode};

impl<B: BlobStore> MirrorRuntime<B> {
    /// Applies the stream's transactions until it ends. A fault that can
    /// pass (the connection, the database, asset storage) ends it as
    /// [`LoopExit::Reconnect`]: the cursor is committed with its
    /// transaction, so the source sends an unfinished one again, whole.
    pub(super) async fn stream_loop(
        &self,
        sse: &mut SseReader,
        allow_overlap: &mut bool,
        shutdown: &mut watch::Receiver<bool>,
        attempts: &mut Attempts,
    ) -> Result<LoopExit, MirrorError> {
        match self.consume(sse, allow_overlap, shutdown, attempts).await {
            Err(err) if err.is_transient() => {
                self.note_transient(&err).await;
                Ok(LoopExit::Reconnect)
            }
            ended => ended,
        }
    }

    async fn consume(
        &self,
        sse: &mut SseReader,
        allow_overlap: &mut bool,
        shutdown: &mut watch::Receiver<bool>,
        attempts: &mut Attempts,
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
            match next? {
                Some(ev @ DecodedEvent::Mutation { .. }) => {
                    if self
                        .push_mutation_event(&mut acc, ev, allow_overlap)
                        .await?
                    {
                        attempts.reset();
                    }
                }
                Some(DecodedEvent::Reset | DecodedEvent::ChannelError) => {
                    return Err(MirrorError::ResumeRefused(
                        "source emitted reset/channelError",
                    ));
                }
                Some(DecodedEvent::Disconnect) | None => return Ok(LoopExit::Reconnect),
                Some(DecodedEvent::Welcome | DecodedEvent::Welcomeback) => {
                    return Err(MirrorError::Protocol("unexpected handshake on open stream"));
                }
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
