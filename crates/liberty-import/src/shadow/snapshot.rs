//! Byte-bounded batches of complete snapshot documents. One oversized
//! document travels alone under the archive reader's per-line limit.

use std::path::Path;

use liberty_core::ImportLimits;
use liberty_store::ShadowRehearsal;
use serde_json::Value;

use super::{Lines, ShadowError};
use crate::ArchiveReader;
use crate::document::header::{Header, object};

pub(super) enum Snapshot<'a> {
    Replay(&'a Path),
    Content(&'a Path),
}

enum Batch {
    Replay(Vec<Value>),
    Content(Vec<String>),
}

impl Batch {
    fn push(&mut self, raw: String) -> Result<(), &'static str> {
        match self {
            Self::Replay(rows) => {
                let body = object(&raw, "expected a document object")?;
                Header::parse(&body)?;
                rows.push(body);
            }
            Self::Content(rows) => {
                Header::content(&raw)?;
                rows.push(raw);
            }
        }
        Ok(())
    }

    async fn flush(
        &mut self,
        phase: Phase,
        state: &mut ShadowRehearsal,
        line: u64,
    ) -> Result<(), ShadowError> {
        match self {
            Self::Replay(rows) => {
                match phase {
                    Phase::Opening => state.insert(rows).await?,
                    Phase::Expected => require_match(state.compare(rows).await?, line)?,
                }
                rows.clear();
            }
            Self::Content(rows) => {
                match phase {
                    Phase::Opening => state.insert_content(rows).await?,
                    Phase::Expected => require_match(state.compare_content(rows).await?, line)?,
                }
                rows.clear();
            }
        }
        Ok(())
    }
}

fn require_match(matched: bool, line: u64) -> Result<(), ShadowError> {
    if !matched {
        return Err(ShadowError::Mismatch { line });
    }
    Ok(())
}

#[derive(Clone, Copy)]
pub(super) enum Phase {
    Opening,
    Expected,
}

impl Phase {
    /// O(input bytes) decoding, O(pipeline bytes + largest line) input held.
    pub(super) async fn read(
        self,
        state: &mut ShadowRehearsal,
        snapshot: Snapshot<'_>,
        limits: ImportLimits,
    ) -> Result<u64, ShadowError> {
        let input = match self {
            Self::Opening => "opening snapshot",
            Self::Expected => "expected snapshot",
        };
        let (mut lines, mut batch) = match snapshot {
            Snapshot::Replay(path) => {
                (Lines::open(input, path, limits)?, Batch::Replay(Vec::new()))
            }
            Snapshot::Content(path) => {
                let reader = ArchiveReader::open_ndjson(path, limits)
                    .map_err(|error| Lines::refusal(input, &error))?;
                (Lines { input, reader }, Batch::Content(Vec::new()))
            }
        };
        let mut bytes = 0;
        let mut last = 0;
        let mut count = 0;
        while let Some((line, raw)) = lines.next().await? {
            let size = raw.len() as u64;
            if bytes > 0 && size > limits.pipeline_bytes.saturating_sub(bytes) {
                batch.flush(self, state, last).await?;
                bytes = 0;
            }
            batch.push(raw).map_err(|reason| ShadowError::Document {
                input,
                line,
                reason,
            })?;
            bytes += size;
            last = line;
            count += 1;
        }
        batch.flush(self, state, last).await?;
        Ok(count)
    }
}
