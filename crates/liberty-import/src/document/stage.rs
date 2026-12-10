//! The document stage: the archive's `data.ndjson` lines, prepared one by
//! one (`prepare`), stream as one NDJSON input into the store's chunked
//! writer (`Store::import_next_chunk`): each chunk of at most
//! `ImportLimits::chunk_bytes` commits its documents, log rows and the
//! job's checkpoint in one transaction. On resume the store skips the
//! committed prefix after checking its hash, with no writes.
//!
//! Two halves run concurrently on the caller's task: the producer reads and
//! prepares, the consumer commits chunks; a channel of at most
//! [`LINE_CAPACITY`] lines and `ImportLimits::pipeline_bytes` between them
//! (one larger line passes alone). `O(documents bytes)` time,
//! `O(pipeline_bytes + largest document + chunk batch)` memory.

use std::io::BufReader;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use std::sync::mpsc as std_mpsc;

use liberty_core::{AssetId, DocumentId};
use liberty_store::{ImportDocument, ImportJob, ResumableSource, Store, StoreError, read_ndjson};
use tokio::sync::mpsc;

use super::lines::{Line, LineReader, WithRefs};
use super::prepare::DocumentStage;
use crate::archive::{ArchiveEntry, ArchiveReader};
use crate::budget::ByteBudget;
use crate::options::IMPORT_AUTHOR;
use crate::report::Sampled;
use crate::tally::Tally;
use crate::{Error, Result};

/// Prepared lines in flight between the producer and the writer.
const LINE_CAPACITY: usize = 64;

/// Writes the archive's documents from `reader` through `job`; returns the
/// first entry that is not a document, or `None` at the archive's end.
pub(crate) async fn write_documents(
    store: &Store,
    job: &mut ImportJob,
    reader: &mut ArchiveReader,
    (stage, budget): (&DocumentStage<'_>, &ByteBudget),
    tally: &mut Tally,
) -> Result<Option<ArchiveEntry>> {
    let (tx, rx) = mpsc::channel(LINE_CAPACITY);
    let (refs_tx, refs_rx) = std_mpsc::channel();
    let aborted = Arc::new(AtomicBool::new(false));
    let lines = read_ndjson(BufReader::new(LineReader::new(rx, Arc::clone(&aborted))));
    let source = WithRefs::new(lines, refs_rx);
    let out = Out {
        lines: tx,
        budget,
        refs: refs_tx,
        aborted: &aborted,
    };
    let produce = produce(reader, out, stage, tally, job.checkpoint.documents);
    let (produced, committed) = tokio::join!(
        produce,
        commit(store, job, source, stage.options.progress.as_deref())
    );
    // The writer's error is the cause when the producer only saw it stop.
    let (next, written) = match (produced, committed) {
        (Err(Error::WriterStopped { .. }) | Ok(_), Err(error)) | (Err(error), _) => {
            return Err(error);
        }
        (Ok(next), Ok(totals)) => (next, totals),
    };
    tally.report.documents.written = written.written;
    tally.report.documents.existing = written.existing;
    Ok(next)
}

/// Where the producer sends a prepared document: its asset ids, then its
/// line; `aborted` is marked before the senders drop on an error.
struct Out<'a> {
    lines: mpsc::Sender<Line>,
    budget: &'a ByteBudget,
    refs: std_mpsc::Sender<Vec<AssetId>>,
    aborted: &'a AtomicBool,
}

/// Reads documents from `reader`, prepares them and sends them; returns
/// the first entry that is not a document. On an error it marks `aborted`
/// before dropping the senders, so the open chunk rolls back.
async fn produce(
    reader: &mut ArchiveReader,
    out: Out<'_>,
    stage: &DocumentStage<'_>,
    tally: &mut Tally,
    checkpoint: u64,
) -> Result<Option<ArchiveEntry>> {
    let abort = |error: Error| {
        out.aborted.store(true, Ordering::Release);
        error
    };
    let stopped = || Error::WriterStopped { stage: "documents" };
    let mut prepared_rows = 0;
    loop {
        let (line, raw) = match reader.next_for_import().await {
            None => return Ok(None),
            Some(Err(error)) => return Err(abort(error)),
            Some(Ok(ArchiveEntry::Document { line, raw, .. })) => (line, raw),
            Some(Ok(other)) => return Ok(Some(other)),
        };
        let Some(prepared) = stage.prepare(line, raw, tally).map_err(abort)? else {
            continue;
        };
        // The store checkpoints every prepared row, including projected
        // groups. Count only content at that boundary, before the suffix
        // adds its own groups to the archive-wide report.
        prepared_rows += 1;
        if prepared_rows == checkpoint {
            tally.report.documents.already_committed =
                checkpoint - tally.report.system_documents.projected.total;
        }
        // The ids first: the writer takes them when it reads the line.
        if out.refs.send(prepared.asset_refs).is_err() {
            return Err(stopped());
        }
        let room = out
            .budget
            .take(prepared.line.len() as u64)
            .await
            .map_err(abort)?;
        if out.lines.send((prepared.line, room)).await.is_err() {
            return Err(stopped());
        }
    }
}

/// What the committed chunks of one run wrote and left out.
#[derive(Debug, Default)]
struct Committed {
    written: u64,
    existing: Sampled<DocumentId>,
}

/// Commits chunks of `source` until it is exhausted.
async fn commit<S>(
    store: &Store,
    job: &mut ImportJob,
    source: S,
    progress: Option<&dyn crate::ImportProgress>,
) -> Result<Committed>
where
    S: Iterator<Item = std::result::Result<ImportDocument, StoreError>>
        + ResumableSource
        + Send
        + 'static,
{
    let mut totals = Committed::default();
    store
        .import_all(job, source, IMPORT_AUTHOR, |chunk| {
            let writes = chunk.written as u64;
            totals.written += writes;
            if let Some(progress) = progress {
                progress.committed(writes);
            }
            for skipped in chunk.skipped {
                totals.existing.push(skipped.id);
            }
        })
        .await?;
    Ok(totals)
}
