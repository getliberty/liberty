//! The prepared documents as the store's chunk writer reads them.
//!
//! - [`LineReader`]: the prepared lines as a byte stream (one JSON line
//!   each), so the store's own NDJSON reader (`read_ndjson`) positions and
//!   hashes them for the job's checkpoint and resume, exactly as `liberty
//!   seed` does.
//! - [`WithRefs`]: each document the store's reader yields, paired with the
//!   asset ids it points at ([`ImportDocument`]), which the producer sends
//!   just before the line; the chunk writer records those of the documents
//!   it writes (`public.import_asset_refs`).
//!
//! The producer sends lines over a bounded channel, each with the room it
//! takes in the byte budget ([`Line`]); the store reads them on its
//! blocking pool, and a line's room is given back once it has been read.

use std::io::{self, Read};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc as std_mpsc;

use liberty_core::AssetId;
use liberty_store::{
    DocumentBody, ImportDocument, ImportError, NdjsonError, ResumableSource, SourceOffset,
    SourcePosition, StoreError,
};
use tokio::sync::mpsc;

use crate::budget::Room;

/// A prepared line and its room in the byte budget.
pub(crate) type Line = (Vec<u8>, Room);

/// Reads the lines a producer sends, then end of input; or an error when
/// the producer stopped on an error (`aborted`), so the store rolls the
/// open chunk back instead of committing a partial one.
#[derive(Debug)]
pub(crate) struct LineReader {
    rx: mpsc::Receiver<Line>,
    aborted: Arc<AtomicBool>,
    current: Vec<u8>,
    /// The current line's room, given back when the next one is taken.
    room: Option<Room>,
    at: usize,
}

impl LineReader {
    pub(crate) fn new(rx: mpsc::Receiver<Line>, aborted: Arc<AtomicBool>) -> Self {
        Self {
            rx,
            aborted,
            current: Vec::new(),
            room: None,
            at: 0,
        }
    }
}

impl Read for LineReader {
    /// Blocks for the next line when the current one is used up (call it
    /// off the async runtime: the store does). `O(bytes)`.
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        while self.at == self.current.len() {
            self.room = None;
            let Some((line, room)) = self.rx.blocking_recv() else {
                if self.aborted.load(Ordering::Acquire) {
                    let input = "data.ndjson";
                    return Err(io::Error::other(ImportError::InputAborted { input }));
                }
                return Ok(0);
            };
            self.current = line;
            self.room = Some(room);
            self.at = 0;
        }
        let n = buf.len().min(self.current.len() - self.at);
        buf[..n].copy_from_slice(&self.current[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

/// The store's NDJSON documents `S`, each with the asset ids the producer
/// sent for it. The producer sends a document's ids before its line, so
/// they are always there when the document is; at most one entry per line
/// in flight, each no larger than the pointers it came from.
#[derive(Debug)]
pub(crate) struct WithRefs<S> {
    docs: S,
    refs: std_mpsc::Receiver<Vec<AssetId>>,
}

impl<S> WithRefs<S> {
    pub(crate) const fn new(docs: S, refs: std_mpsc::Receiver<Vec<AssetId>>) -> Self {
        Self { docs, refs }
    }
}

impl<S> Iterator for WithRefs<S>
where
    S: Iterator<Item = Result<DocumentBody, NdjsonError>>,
{
    type Item = Result<ImportDocument, StoreError>;

    fn next(&mut self) -> Option<Self::Item> {
        let body = match self.docs.next()? {
            Ok(body) => body,
            Err(error) => return Some(Err(error.into())),
        };
        Some(match self.refs.try_recv() {
            Ok(asset_refs) => Ok(ImportDocument { body, asset_refs }),
            Err(error) => Err(StoreError::InvalidDocument {
                id: "(asset references)".to_owned(),
                reason: format!("a document came without its asset references: {error}"),
            }),
        })
    }
}

impl<S: ResumableSource> ResumableSource for WithRefs<S> {
    fn offset(&self) -> SourceOffset {
        self.docs.offset()
    }

    fn position(&self) -> SourcePosition {
        self.docs.position()
    }
}
