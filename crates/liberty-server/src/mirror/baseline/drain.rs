//! Dedicated concurrent SSE drain task used during baseline snapshot import
//! so baseline batch flushes and asset downloads never starve SSE buffering.

use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

use crate::mirror::sse::{DecodedEvent, SseReader};
use crate::mirror::{MirrorError, redact};

pub(super) const SSE_CHANNEL_CAPACITY: usize = 1_024;

pub(super) struct SseDrainTask<B = hyper::body::Incoming> {
    stop_tx: Option<oneshot::Sender<()>>,
    pub(super) rx: mpsc::Receiver<Result<DecodedEvent, MirrorError>>,
    handle: JoinHandle<SseReader<B>>,
}

impl<B> SseDrainTask<B>
where
    B: hyper::body::Body<Data = axum::body::Bytes> + Unpin + Send + 'static,
    B::Error: std::fmt::Display + Send,
{
    pub(super) fn spawn(sse: SseReader<B>, max_buffer_bytes: u64) -> Self {
        let (stop_tx, stop_rx) = oneshot::channel();
        let (tx, rx) = mpsc::channel(SSE_CHANNEL_CAPACITY);
        let handle = tokio::spawn(drain_sse_loop(sse, stop_rx, tx, max_buffer_bytes));
        Self {
            stop_tx: Some(stop_tx),
            rx,
            handle,
        }
    }

    pub(super) async fn finish(
        mut self,
        buffered: &mut Vec<DecodedEvent>,
    ) -> Result<SseReader<B>, MirrorError> {
        if let Some(tx) = self.stop_tx.take()
            && tx.send(()).is_err()
        {
            tracing::debug!("bootstrap SSE drain task already finished before stop signal");
        }
        while let Some(item) = self.rx.recv().await {
            match item {
                Ok(ev) => buffered.push(ev),
                Err(err) => {
                    self.rx.close();
                    self.handle.abort();
                    return Err(err);
                }
            }
        }
        self.handle.await.map_err(|err| {
            redact(
                err,
                MirrorError::Protocol("bootstrap SSE reader task failed"),
            )
        })
    }

    pub(super) fn abort(mut self) {
        self.stop_tx.take();
        self.rx.close();
        self.handle.abort();
    }
}

async fn drain_sse_loop<B>(
    mut sse: SseReader<B>,
    mut stop_rx: oneshot::Receiver<()>,
    tx: mpsc::Sender<Result<DecodedEvent, MirrorError>>,
    max_buffer_bytes: u64,
) -> SseReader<B>
where
    B: hyper::body::Body<Data = axum::body::Bytes> + Unpin + Send + 'static,
    B::Error: std::fmt::Display + Send,
{
    let mut buffered_bytes = 0u64;
    loop {
        let next = tokio::select! {
            biased;
            _ = &mut stop_rx => return sse,
            res = sse.next_event() => res,
        };
        let item = validate_bootstrap_event(next, &mut buffered_bytes, max_buffer_bytes);
        let failed = item.is_err();
        if tx.send(item).await.is_err() || failed {
            return sse;
        }
    }
}

fn validate_bootstrap_event(
    res: Result<Option<DecodedEvent>, MirrorError>,
    buffered_bytes: &mut u64,
    max_buffer_bytes: u64,
) -> Result<DecodedEvent, MirrorError> {
    let Some(ev) = res? else {
        return Err(MirrorError::Protocol(
            "source listener closed during baseline bootstrap",
        ));
    };
    match &ev {
        DecodedEvent::Reset | DecodedEvent::ChannelError | DecodedEvent::Disconnect => {
            return Err(MirrorError::ResumeRefused(
                "listener interrupted during baseline bootstrap",
            ));
        }
        DecodedEvent::Mutation { payload_bytes, .. } => {
            *buffered_bytes = buffered_bytes.saturating_add(*payload_bytes);
            if *buffered_bytes > max_buffer_bytes {
                return Err(MirrorError::Protocol(
                    "buffered SSE events exceeded bootstrap memory cap",
                ));
            }
        }
        DecodedEvent::Welcome | DecodedEvent::Welcomeback => {
            return Err(MirrorError::Protocol(
                "unexpected handshake during bootstrap",
            ));
        }
    }
    Ok(ev)
}
