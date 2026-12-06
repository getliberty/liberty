//! [`Store::import_all`]: the chunk loop every bulk-import runner shares
//! (`liberty seed`, `liberty import`): commit chunks until the input is
//! exhausted, handing each committed chunk to the runner's tally.

use super::checkpoint::{ChunkReport, CommittedChunk, ImportJob};
use super::source::ResumableSource;
use crate::error::StoreError;
use crate::seed::asset_refs::ImportDocument;
use crate::store::Store;

impl Store {
    /// Commits chunks of `source` through `job` ([`Store::import_next_chunk`])
    /// until it is exhausted, calling `on_chunk` with each chunk this run
    /// committed; chunks a resume finds already committed are skipped
    /// without a call. The job stays open: finishing it is the caller's.
    ///
    /// Complexity: `O(input bytes)`, in the memory of one chunk.
    pub async fn import_all<S, D, E, F>(
        &self,
        job: &mut ImportJob,
        mut source: S,
        author: &str,
        mut on_chunk: F,
    ) -> Result<(), StoreError>
    where
        S: Iterator<Item = Result<D, E>> + ResumableSource + Send + 'static,
        D: Into<ImportDocument>,
        E: Send + 'static,
        StoreError: From<E>,
        F: FnMut(CommittedChunk) + Send,
    {
        loop {
            let (rest, report) = self.import_next_chunk(job, source, author).await?;
            source = rest;
            match report {
                ChunkReport::Committed(chunk) => on_chunk(chunk),
                ChunkReport::AlreadyCommitted { .. } => {}
                ChunkReport::Exhausted => return Ok(()),
            }
        }
    }
}
