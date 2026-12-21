//! `put_stream`: one plain write for a body that fits in one part, a
//! multipart upload for a larger one.
//!
//! Memory: up to one part is buffered before the decision. Then every
//! chunk is cut into slices of at most one part (zero-copy) and each slice
//! waits until at most [`MAX_PARTS_IN_FLIGHT`] parts are uploading, so one
//! upload holds at most `MAX_PARTS_IN_FLIGHT + 1` parts in flight plus a
//! partial part: `(MAX_PARTS_IN_FLIGHT + 2) × PART_SIZE` = 20 MiB whatever
//! the body's size or chunking (and the body's current chunk, which the
//! caller allocated). A chunk under [`COPY_BELOW`] is copied into a shared
//! block instead: a client that sends a byte at a time would otherwise
//! hold a handle and an allocation per byte.
//!
//! Failure: a body error or a store error aborts the upload and returns
//! the first error (a body over its cap stays [`BlobError::TooLarge`]); a
//! failed abort is logged beside it. Dropping the future mid-upload (the
//! client went away) spawns the abort, bounded by [`DetachedAborts`]; a
//! drop in the middle of starting, completing or aborting the upload hands
//! that request to the same slots ([`cancel`]). Orphan parts left by a failed
//! abort are removed by the bucket's `AbortIncompleteMultipartUpload`
//! lifecycle rule (deploy/README.md).

use std::sync::Arc;

use ::object_store::path::Path;
use ::object_store::{
    MultipartUpload, ObjectStore, ObjectStoreExt as _, PutMultipartOptions, PutPayloadMut,
    WriteMultipart,
};
use bytes::Bytes;
use futures_util::StreamExt as _;
use futures_util::stream::BoxStream;

use super::aborts::DetachedAborts;
use super::{ObjectStoreBlobs, errors};
use crate::blob::{BlobError, BlobKey, Stored};

/// Bytes per part.
const PART_SIZE: usize = ObjectStoreBlobs::PART_SIZE;

/// Parts uploading at once while the next one fills.
const MAX_PARTS_IN_FLIGHT: usize = 2;

/// Chunks shorter than this are copied together, longer ones kept as they
/// are: the block size of [`PutPayloadMut`].
const COPY_BELOW: usize = 8 * 1024;

/// The most one upload buffers (module header): parts in flight, the one
/// waiting for a slot and a partial part.
pub(super) const BUFFER_BYTES: u64 = ((MAX_PARTS_IN_FLIGHT + 2) * PART_SIZE) as u64;

/// Writes `body` under `key` (`path`).
pub(super) async fn put_stream(
    store: &Arc<dyn ObjectStore>,
    aborts: &DetachedAborts,
    key: &BlobKey,
    path: &Path,
    mut body: BoxStream<'_, Result<Bytes, BlobError>>,
) -> Result<Stored, BlobError> {
    let (first, overflow) = first_part(&mut body).await?;
    let Some(overflow) = overflow else {
        let bytes = first.content_length() as u64;
        store
            .put(path, first.freeze())
            .await
            .map_err(errors::backend)?;
        return Ok(Stored::OnePut { bytes });
    };
    let upload = start(store, path, key, aborts).await?;
    let mut guard = AbortOnDrop {
        writer: None,
        key: key.clone(),
        aborts: aborts.clone(),
    };
    let writer = guard
        .writer
        .insert(WriteMultipart::new_with_chunk_size(upload, PART_SIZE));
    let mut bytes = 0_u64;
    let filled = fill(writer, first, overflow, &mut body, &mut bytes).await;
    // Disarmed: from here this function finishes or aborts the upload.
    let Some(writer) = guard.writer.take() else {
        unreachable!("the writer was inserted above and is taken only here")
    };
    match filled {
        Ok(()) => {
            // Every part has finished (`fill` waits for them), so a part's
            // error took the path below. `finish` uploads the last part and
            // completes; when that fails and its own abort fails too,
            // upstream returns the abort's error and drops the first one.
            cancel::run(Box::pin(writer.finish()), cancel::finish, key, aborts)
                .await
                .map_err(errors::backend)?;
            Ok(Stored::Multipart {
                bytes,
                parts: part_count(bytes),
            })
        }
        Err(failure) => {
            let aborted = cancel::run(Box::pin(writer.abort()), cancel::finish, key, aborts).await;
            Err(after_abort(key, failure, aborted))
        }
    }
}

/// Buffers `body` up to one part: the part, and the chunk that would
/// overflow it (`None` when the whole body fits).
async fn first_part(
    body: &mut BoxStream<'_, Result<Bytes, BlobError>>,
) -> Result<(PutPayloadMut, Option<Bytes>), BlobError> {
    let mut first = PutPayloadMut::new();
    while let Some(chunk) = body.next().await {
        let chunk = chunk?;
        if first.content_length() + chunk.len() > PART_SIZE {
            return Ok((first, Some(chunk)));
        }
        if chunk.len() < COPY_BELOW {
            first.extend_from_slice(&chunk);
        } else {
            first.push(chunk);
        }
    }
    Ok((first, None))
}

/// Starts the multipart upload of `key` (`path`), under [`cancel::run`].
async fn start(
    store: &Arc<dyn ObjectStore>,
    path: &Path,
    key: &BlobKey,
    aborts: &DetachedAborts,
) -> Result<Box<dyn MultipartUpload>, BlobError> {
    let starting: cancel::Request<_> = {
        let store = Arc::clone(store);
        let path = path.clone();
        Box::pin(async move {
            store
                .put_multipart_opts(&path, PutMultipartOptions::default())
                .await
        })
    };
    cancel::run(starting, cancel::abort_started, key, aborts)
        .await
        .map_err(errors::backend)
}

/// Feeds the first part, the overflow chunk and the rest of `body` into
/// `writer`, then waits for every part in flight.
async fn fill(
    writer: &mut WriteMultipart,
    first: PutPayloadMut,
    overflow: Bytes,
    body: &mut BoxStream<'_, Result<Bytes, BlobError>>,
    bytes: &mut u64,
) -> Result<(), BlobError> {
    for chunk in first.freeze().into_iter().chain([overflow]) {
        feed(writer, chunk, bytes).await?;
    }
    while let Some(chunk) = body.next().await {
        feed(writer, chunk?, bytes).await?;
    }
    writer.wait_for_capacity(0).await.map_err(errors::backend)
}

/// Writes `chunk` in slices of at most one part, each after a free slot.
async fn feed(
    writer: &mut WriteMultipart,
    mut chunk: Bytes,
    bytes: &mut u64,
) -> Result<(), BlobError> {
    *bytes += chunk.len() as u64;
    while !chunk.is_empty() {
        writer
            .wait_for_capacity(MAX_PARTS_IN_FLIGHT)
            .await
            .map_err(errors::backend)?;
        let slice = chunk.split_to(chunk.len().min(PART_SIZE));
        if slice.len() < COPY_BELOW {
            writer.write(&slice);
        } else {
            writer.put(slice);
        }
    }
    Ok(())
}

/// Aborts a multipart upload that is dropped before it finished (the
/// `put_stream` future was cancelled): the abort runs as its own task,
/// when a slot is free.
struct AbortOnDrop {
    writer: Option<WriteMultipart>,
    key: BlobKey,
    aborts: DetachedAborts,
}

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        let Some(writer) = self.writer.take() else {
            return;
        };
        // Every outcome is logged by `spawn`; none needs more here.
        self.aborts.spawn(&self.key, writer.abort());
    }
}

/// The upload failed with `failure` and was aborted with `outcome`:
/// `failure` is returned whatever the abort did, a failed abort is logged
/// with it (never dropped, never in its place).
fn after_abort(
    key: &BlobKey,
    failure: BlobError,
    outcome: Result<(), ::object_store::Error>,
) -> BlobError {
    if let Err(abort) = outcome {
        tracing::warn!(
            key = key.as_str(),
            failure = &failure as &dyn std::error::Error,
            error = &abort as &dyn std::error::Error,
            "aborting a failed multipart upload failed too; the bucket's lifecycle rule removes its parts"
        );
    }
    failure
}

/// `ceil(bytes / PART_SIZE)`, the parts [`WriteMultipart`] cut.
fn part_count(bytes: u64) -> u64 {
    bytes.div_ceil(PART_SIZE as u64)
}

mod cancel;
#[cfg(test)]
mod tests;
