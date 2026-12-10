//! Typed stream items yielded by the export archive reader and export asset
//! file-name parsing. An `assets.json` entry is keyed by the store's
//! [`AssetFieldKey`] and carries `liberty-assets`' [`ExportedAssetFields`]
//! (one implementation each; server-owned fields are stripped there).

use std::ops::ControlFlow;
use std::sync::Arc;

use bytes::Bytes;
use liberty_assets::ExportedAssetFields;
use liberty_core::{AssetFamily, AssetId, AssetIdError};
use liberty_store::AssetFieldKey;

use super::channel::BoundedQueue;
use crate::Result;

/// Bounded chunk stream of one asset file's bytes from the archive reader.
///
/// Callers must drain (or drop) each `AssetBody` before the reader thread can
/// advance past that asset entry in a sequential tar stream. Dropping an
/// `AssetBody` early cleanly unblocks the reader thread; dropping
/// [`super::ArchiveReader`] while an `AssetBody` is still alive also cancels
/// cleanly without deadlocking.
#[derive(Debug)]
pub struct AssetBody {
    queue: Arc<BoundedQueue<Result<Bytes>>>,
}

impl AssetBody {
    pub(super) const fn new(queue: Arc<BoundedQueue<Result<Bytes>>>) -> Self {
        Self { queue }
    }

    /// Receives the next bounded chunk asynchronously.
    pub async fn next_chunk(&mut self) -> Option<Result<Bytes>> {
        self.queue.recv_async().await
    }

    /// Receives the next bounded chunk synchronously without a Tokio runtime.
    pub fn next_chunk_blocking(&mut self) -> Option<Result<Bytes>> {
        self.queue.recv_blocking()
    }

    /// Consume the stream without buffering it, propagating late read errors.
    pub(crate) async fn drain(mut self) -> Result<()> {
        while let Some(chunk) = self.next_chunk().await {
            chunk?;
        }
        Ok(())
    }

    /// Drains all chunks asynchronously into one byte buffer.
    pub async fn collect_bytes(mut self) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        while let Some(chunk) = self.next_chunk().await {
            out.extend_from_slice(&chunk?);
        }
        Ok(out)
    }

    /// Drains all chunks synchronously into one byte buffer.
    pub fn collect_bytes_blocking(mut self) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        while let Some(chunk) = self.next_chunk_blocking() {
            out.extend_from_slice(&chunk?);
        }
        Ok(out)
    }
}

impl Drop for AssetBody {
    fn drop(&mut self) {
        self.queue.close_consumer();
    }
}

/// One typed entry streamed from a `sanity dataset export` archive, directory
/// or bare NDJSON file in source order.
#[derive(Debug)]
pub enum ArchiveEntry {
    /// One non-empty UTF-8 line from `data.ndjson` (checked free of `U+0000`
    /// and within `ImportLimits::max_document_bytes`).
    Document {
        /// 1-based line number inside `data.ndjson`.
        line: u64,
        /// Byte offset of the start of this line in `data.ndjson`.
        offset: u64,
        /// Raw JSON text without trailing `\r` or `\n`.
        raw: String,
    },
    /// One key/value entry streamed from `assets.json` (`O(entry)` memory).
    AssetFields {
        /// Key `<image|file>-<sha1>`.
        key: AssetFieldKey,
        /// Exported fields of the asset.
        fields: ExportedAssetFields,
    },
    /// One file under `images/` or `files/`, its body streamed in bounded chunks.
    Asset {
        /// Asset id parsed from the file name through `liberty_core::AssetId`.
        id: AssetId,
        /// Logical archive path (e.g. `images/<file>`).
        name: String,
        /// Declared byte length from the tar header or filesystem metadata.
        declared_size: u64,
        /// Bounded stream of body chunks.
        body: AssetBody,
    },
}

/// A section of an export which must follow the document file.
#[derive(Debug, Clone, Copy)]
pub(crate) enum AssetSection {
    Files,
    Fields,
}

impl AssetSection {
    pub(crate) fn out_of_order(self, entry: String) -> crate::Error {
        let after = match self {
            Self::Files => "the asset files",
            Self::Fields => "assets.json",
        };
        crate::Error::EntryOutOfOrder { entry, after }
    }
}

/// Internal adapter for recording tar header order alongside queued entries.
/// Public synchronous sinks receive the original callbacks in source order.
pub(super) trait SectionSink {
    type Target: ArchiveSink;
    fn section(&mut self, early: Option<AssetSection>) -> &mut Self::Target;
}

pub(super) struct RawSink<'a, S>(pub(super) &'a mut S);

impl<S: ArchiveSink> SectionSink for RawSink<'_, S> {
    type Target = S;

    fn section(&mut self, _early: Option<AssetSection>) -> &mut S {
        self.0
    }
}

/// Consumer callback interface for [`super::read_archive_sync`], allowing both
/// the bounded-channel reader thread and the zero-thread fuzz target to drive
/// the exact same untrusted archive parser.
pub trait ArchiveSink {
    /// Called once per non-empty document line in `data.ndjson`.
    fn on_document(&mut self, line: u64, offset: u64, raw: String) -> Result<ControlFlow<()>>;

    /// Called once per key/value entry streamed from `assets.json`; `bytes`
    /// is about the entry's size in the file (what it holds in memory is of
    /// that order).
    fn on_asset_fields(
        &mut self,
        key: AssetFieldKey,
        fields: ExportedAssetFields,
        bytes: u64,
    ) -> Result<ControlFlow<()>>;

    /// Called when an asset entry begins under `images/` or `files/`.
    fn on_asset_start(
        &mut self,
        id: AssetId,
        name: String,
        declared_size: u64,
    ) -> Result<ControlFlow<()>>;

    /// Called for each bounded chunk of the current asset's body.
    fn on_asset_chunk(&mut self, chunk: &[u8]) -> Result<ControlFlow<()>>;

    /// Called once the current asset's body finishes cleanly.
    fn on_asset_end(&mut self) -> Result<ControlFlow<()>>;
}

/// Parses an asset file name from a `sanity dataset export` archive (`images/<name>`
/// or `files/<name>`) through [`AssetId::from_file_name`].
///
/// Also handles `@sanity/export`'s `.bin` fallback (`EXP/AssetHandler.ts:514-520`)
/// where an extension containing a digit (such
/// as `mp4`, `m4a`, `7z`) is exported as `<sha1>-mp4.bin` instead of `<sha1>.mp4`,
/// delegating to `liberty_core`'s single `AssetId` parser. `O(name.len())`.
pub fn parse_export_asset_file_name(
    family: AssetFamily,
    name: &str,
) -> std::result::Result<AssetId, AssetIdError> {
    let primary = AssetId::from_file_name(family, name);
    if primary.is_ok() {
        return primary;
    }
    if let Some(stem) = name.strip_suffix(".bin") {
        let candidate = format!("{}-{stem}", family.prefix());
        if let Ok(parsed) = candidate.parse::<AssetId>()
            && parsed.kind.family() == family
            && parsed
                .extension
                .as_str()
                .bytes()
                .any(|b| b.is_ascii_digit())
        {
            return Ok(parsed);
        }
    }
    primary
}
