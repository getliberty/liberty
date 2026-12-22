//! Bounded streaming NDJSON baseline importer with a dedicated concurrent SSE
//! reader task feeding a bounded channel so baseline batch flushes and asset
//! downloads never starve SSE draining during bootstrap.

mod drain;

use std::time::Duration;

use http_body_util::BodyExt as _;
use liberty_assets::BlobStore;
use liberty_core::ImportLimits;
use liberty_store::{DatasetHandle, MirrorBaselineDoc, Store};
use tokio::sync::mpsc;
use tokio::time::error::Elapsed;
use tokio::time::timeout;

use self::drain::SseDrainTask;
use super::assets::{AssetDescriptor, MirrorAssetSyncer};
use super::group::parse_baseline_doc;
use super::sse::{DecodedEvent, SseReader};
use super::{MirrorError, redact};

const MAX_BATCH_DOCS: usize = 256;

/// Output of streaming the opening baseline snapshot.
pub(crate) struct BaselineResult {
    pub(crate) buffered_events: Vec<DecodedEvent>,
    pub(crate) documents: u64,
    pub(crate) assets: u64,
}

#[derive(Default)]
struct BaselineAcc {
    max_line: u64,
    pipeline_bytes: u64,
    line_buf: Vec<u8>,
    batch_docs: Vec<MirrorBaselineDoc>,
    batch_assets: Vec<AssetDescriptor>,
    batch_bytes: u64,
    buffered: Vec<DecodedEvent>,
    total_docs: u64,
    total_assets: u64,
}

impl BaselineAcc {
    fn new(limits: ImportLimits) -> Self {
        Self {
            max_line: limits.max_document_bytes,
            pipeline_bytes: limits.pipeline_bytes,
            ..Self::default()
        }
    }

    fn should_flush(&self) -> bool {
        self.batch_docs.len() >= MAX_BATCH_DOCS || self.batch_bytes >= self.pipeline_bytes
    }

    async fn flush<B: BlobStore>(
        &mut self,
        store: &Store,
        ds: &DatasetHandle,
        asset_syncer: &MirrorAssetSyncer<B>,
    ) -> Result<(), MirrorError> {
        if self.batch_docs.is_empty() {
            return Ok(());
        }
        let docs = std::mem::take(&mut self.batch_docs);
        let assets = std::mem::take(&mut self.batch_assets);
        self.batch_bytes = 0;
        let synced_assets = asset_syncer.sync_many(&assets).await?;
        let written = store.write_mirror_baseline_batch(ds, docs).await?;
        if synced_assets > 0 {
            store.record_mirror_assets_synced(ds, synced_assets).await?;
        }
        self.total_docs += written;
        self.total_assets += synced_assets.cast_unsigned();
        Ok(())
    }
}

/// Streams NDJSON documents from `export_body` into `store` in bounded chunks
/// while a dedicated bounded SSE reader task concurrently drains `sse`.
pub(crate) async fn import_baseline<B: BlobStore>(
    store: &Store,
    ds: &DatasetHandle,
    asset_syncer: &MirrorAssetSyncer<B>,
    mut export_body: hyper::body::Incoming,
    sse: SseReader,
    limits: ImportLimits,
    idle_timeout: Duration,
) -> Result<(SseReader, BaselineResult), MirrorError> {
    let max_buffer_bytes = limits.chunk_bytes.saturating_mul(2);
    let mut drain = SseDrainTask::spawn(sse, max_buffer_bytes);
    let mut acc = BaselineAcc::new(limits);
    let stream_res = stream_export(
        store,
        ds,
        asset_syncer,
        &mut export_body,
        &mut drain.rx,
        &mut acc,
        idle_timeout,
    )
    .await;
    if let Err(err) = stream_res {
        drain.abort();
        return Err(err);
    }
    let sse = drain.finish(&mut acc.buffered).await?;
    Ok((
        sse,
        BaselineResult {
            buffered_events: acc.buffered,
            documents: acc.total_docs,
            assets: acc.total_assets,
        },
    ))
}

async fn stream_export<B: BlobStore>(
    store: &Store,
    ds: &DatasetHandle,
    asset_syncer: &MirrorAssetSyncer<B>,
    export_body: &mut hyper::body::Incoming,
    rx: &mut mpsc::Receiver<Result<DecodedEvent, MirrorError>>,
    acc: &mut BaselineAcc,
    idle_timeout: Duration,
) -> Result<(), MirrorError> {
    loop {
        tokio::select! {
            biased;
            maybe = rx.recv() => {
                let item = maybe.ok_or(MirrorError::Protocol(
                    "source listener closed during baseline bootstrap",
                ))?;
                acc.buffered.push(item?);
            }
            frame_res = timeout(idle_timeout, export_body.frame()) => {
                let frame = frame_res.map_err(|Elapsed { .. }| MirrorError::Timeout)?;
                match frame {
                    Some(Ok(chunk)) => {
                        if let Some(data) = chunk.data_ref() {
                            consume_chunk(data, acc)?;
                            if acc.should_flush() {
                                acc.flush(store, ds, asset_syncer).await?;
                            }
                        }
                    }
                    Some(Err(err)) => return Err(MirrorError::Transport(err.to_string())),
                    None => break,
                }
            }
        }
    }
    if !acc.line_buf.is_empty() {
        let tail = std::mem::take(&mut acc.line_buf);
        process_line(tail, acc)?;
    }
    acc.flush(store, ds, asset_syncer).await
}

fn consume_chunk(data: &[u8], acc: &mut BaselineAcc) -> Result<(), MirrorError> {
    let mut start = 0;
    for (idx, &byte) in data.iter().enumerate() {
        if byte == b'\n' {
            let slice = &data[start..idx];
            if (acc.line_buf.len() as u64).saturating_add(slice.len() as u64) > acc.max_line {
                return Err(MirrorError::Protocol(
                    "export line exceeds max document size",
                ));
            }
            acc.line_buf.extend_from_slice(slice);
            let raw = std::mem::take(&mut acc.line_buf);
            process_line(raw, acc)?;
            start = idx + 1;
        }
    }
    let tail = &data[start..];
    if (acc.line_buf.len() as u64).saturating_add(tail.len() as u64) > acc.max_line {
        return Err(MirrorError::Protocol(
            "export line exceeds max document size",
        ));
    }
    acc.line_buf.extend_from_slice(tail);
    Ok(())
}

fn process_line(mut raw: Vec<u8>, acc: &mut BaselineAcc) -> Result<(), MirrorError> {
    if raw.last() == Some(&b'\r') {
        raw.pop();
    }
    if raw.iter().all(u8::is_ascii_whitespace) {
        return Ok(());
    }
    let line_str = String::from_utf8(raw)
        .map_err(|err| redact(err, MirrorError::Protocol("export line is not valid UTF-8")))?;
    let size = line_str.len() as u64;
    if let Some((doc, asset)) = parse_baseline_doc(line_str)? {
        acc.batch_docs.push(doc);
        if let Some(asset) = asset {
            acc.batch_assets.push(asset);
        }
        acc.batch_bytes = acc.batch_bytes.saturating_add(size);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;

    use axum::body::{Body, Bytes};
    use futures_util::stream;

    use super::drain::SSE_CHANNEL_CAPACITY;
    use super::*;

    fn mutation_frame(idx: usize) -> Bytes {
        let s = format!(
            "event: mutation\nid: ev-{idx}\ndata: \
             {{\"eventId\":\"ev-{idx}\",\"documentId\":\"doc-{idx}\",\"transactionId\":\"t-{idx}\",\
             \"transition\":\"appear\",\"identity\":\"u1\",\"mutations\":[],\
             \"result\":{{\"_id\":\"doc-{idx}\",\"_type\":\"post\",\"_rev\":\"t-{idx}\"}},\
             \"resultRev\":\"t-{idx}\",\"timestamp\":\"2026-01-01T00:00:00Z\",\
             \"transactionTotalEvents\":1,\"transactionCurrentEvent\":1,\"visibility\":\"query\"}}\n\n"
        );
        Bytes::from(s)
    }

    #[tokio::test]
    async fn h1_finish_drains_full_sse_channel_without_deadlock() {
        let total = SSE_CHANNEL_CAPACITY + 20;
        let (tx, mut rx) = mpsc::channel(total + 2);
        for i in 0..total {
            tx.send(mutation_frame(i)).await.unwrap();
        }
        let body = Body::from_stream(stream::poll_fn(move |cx| {
            rx.poll_recv(cx).map(|opt| opt.map(Ok::<_, Infallible>))
        }));
        let sse = SseReader::new(body, 64 << 10, Duration::from_secs(5));
        let drain = SseDrainTask::spawn(sse, 64 << 20);

        // The drain task fills the bounded channel, then blocks on tx.send().
        tokio::time::timeout(Duration::from_secs(30), async {
            while drain.rx.len() < SSE_CHANNEL_CAPACITY {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await
        .expect("the drain task fills its channel");

        let mut buffered = Vec::new();
        let mut sse = tokio::time::timeout(Duration::from_secs(2), drain.finish(&mut buffered))
            .await
            .expect("SseDrainTask::finish deadlocked with >1024 buffered SSE events")
            .expect("finish must succeed");

        assert!(
            buffered.len() >= SSE_CHANNEL_CAPACITY,
            "expected >={SSE_CHANNEL_CAPACITY} buffered events, got {}",
            buffered.len()
        );
        // Remaining unread events (if stop fired before reading all 1044) must still be on `sse`.
        let mut remaining = 0usize;
        drop(tx);
        while let Some(ev) = sse.next_event().await.unwrap() {
            assert!(matches!(ev, DecodedEvent::Mutation { .. }));
            remaining += 1;
        }
        assert_eq!(buffered.len() + remaining, total, "zero events may be lost");
    }
}
