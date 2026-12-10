//! Bounded PAX (`x`/`g`) and GNU long-name (`L`) tar metadata parsing, plus
//! entry-size and entry-type diagnostics.

use std::io::Read;

use tar::{Entry, EntryType, PaxExtension, PaxExtensions};

use crate::archive::limits::{BoundedEntryReader, RatioGuard, SizeGuard};
use crate::{Error, Result};

/// Maximum permitted size of a PAX (`x`/`g`) or GNU long-name (`L`) metadata
/// header payload, preventing OOM from hostile tar metadata entries.
const MAX_TAR_META_BYTES: u64 = 64 * 1024;

#[derive(Default)]
pub(super) struct PendingMeta {
    pub(super) has_pax: bool,
    pub(super) has_gnu_long_name: bool,
    pub(super) pax_path: Option<Vec<u8>>,
    pub(super) pax_size: Option<u64>,
    pub(super) gnu_long_name: Option<Vec<u8>>,
}

pub(super) struct EntryMeta {
    pub(super) raw_path: Vec<u8>,
    pub(super) header_size: u64,
    pub(super) pax_size: Option<u64>,
}

impl PendingMeta {
    /// Resolve and consume any PAX or GNU overrides for precisely this entry.
    pub(super) fn take_for<R: Read>(&mut self, entry: &Entry<'_, R>) -> EntryMeta {
        let pending = std::mem::take(self);
        let raw_path = pending
            .pax_path
            .or(pending.gnu_long_name)
            .unwrap_or_else(|| entry.path_bytes().into_owned());
        EntryMeta {
            raw_path,
            header_size: entry.size(),
            pax_size: pending.pax_size,
        }
    }

    pub(super) const fn is_empty(&self) -> bool {
        !self.has_pax && !self.has_gnu_long_name
    }
}

pub(super) fn read_meta_payload<R: Read>(
    entry: Entry<'_, R>,
    label: &str,
    ratio: Option<&RatioGuard>,
) -> Result<Vec<u8>> {
    let declared = entry.size();
    check_entry_size(label, declared, MAX_TAR_META_BYTES)?;
    let guard = SizeGuard::new(label.to_owned(), MAX_TAR_META_BYTES);
    let mut bounded = BoundedEntryReader::new(entry, &guard);
    #[expect(
        clippy::cast_possible_truncation,
        reason = "declared <= MAX_TAR_META_BYTES (64 KiB) fits in usize"
    )]
    let mut buf = Vec::with_capacity(declared as usize);
    bounded.read_to_end(&mut buf).map_err(|source| {
        if let Some(err) = ratio.and_then(RatioGuard::take_error) {
            return err;
        }
        if let Some(err) = guard.take_error() {
            return err;
        }
        Error::Io {
            context: label.to_owned(),
            source,
        }
    })?;
    Ok(buf)
}

/// The records of a PAX header (`x` or `g`), each read and checked the way
/// both kinds are: an unreadable record is an I/O error naming `header`; a
/// `GNU.sparse.*` key is refused (sparse files are not supported).
fn pax_records<'a>(
    bytes: &'a [u8],
    header: &'static str,
) -> impl Iterator<Item = Result<PaxExtension<'a>>> {
    PaxExtensions::new(bytes).map(move |ext| {
        let ext = ext.map_err(|source| Error::Io {
            context: header.to_owned(),
            source,
        })?;
        if ext.key_bytes().starts_with(b"GNU.sparse.") {
            return Err(Error::UnsupportedEntryType {
                name: "<PAX sparse>".to_owned(),
                kind: "PAX sparse file".to_owned(),
            });
        }
        Ok(ext)
    })
}

/// Parses a per-entry PAX extended header (`x`) into `pending`.
pub(super) fn parse_pax_meta(bytes: &[u8], pending: &mut PendingMeta) -> Result<()> {
    for ext in pax_records(bytes, "PAX extended header") {
        let ext = ext?;
        let key = ext.key_bytes();
        if key == b"path" {
            pending.pax_path = Some(ext.value_bytes().to_vec());
        } else if key == b"size" {
            let text =
                std::str::from_utf8(ext.value_bytes()).map_err(|err| Error::MalformedTar {
                    message: format!("PAX size is not valid UTF-8: {err}"),
                })?;
            let size = text.parse::<u64>().map_err(|err| Error::MalformedTar {
                message: format!("invalid PAX size `{text}`: {err}"),
            })?;
            pending.pax_size = Some(size);
        }
    }
    Ok(())
}

/// Validates a PAX global header (`g`) without mutating per-entry `PendingMeta`:
/// refuses `GNU.sparse.*` keys and refuses global `path`/`size` overrides.
pub(super) fn validate_pax_global(bytes: &[u8]) -> Result<()> {
    for ext in pax_records(bytes, "PAX global header") {
        let key = ext?.key_bytes();
        if key == b"path" || key == b"size" {
            return Err(Error::MalformedTar {
                message: "PAX global header (`g`) must not carry `path` or `size`".to_owned(),
            });
        }
    }
    Ok(())
}

/// Enforces `pax_size` consistency against the raw tar header `header_size`
/// under `raw(true)` and checks `header_size <= limit` when `max_bytes` is `Some`.
pub(super) fn verify_entry_size(
    logical_name: &str,
    header_size: u64,
    pax_size: Option<u64>,
    max_bytes: Option<u64>,
) -> Result<()> {
    if let Some(pax) = pax_size {
        if let Some(limit) = max_bytes {
            check_entry_size(logical_name, pax, limit)?;
        }
        if pax != header_size {
            return Err(Error::MalformedTar {
                message: format!(
                    "PAX size ({pax}) disagrees with tar header size ({header_size}) for `{logical_name}`"
                ),
            });
        }
    }
    if let Some(limit) = max_bytes {
        check_entry_size(logical_name, header_size, limit)?;
    }
    Ok(())
}

pub(super) fn check_entry_size(name: &str, size: u64, limit: u64) -> Result<()> {
    if size > limit {
        return Err(Error::EntryTooLarge {
            name: name.to_owned(),
            size,
            limit,
        });
    }
    Ok(())
}

pub(super) fn describe_entry_type(kind: EntryType) -> String {
    match kind {
        EntryType::Link => "hard link".to_owned(),
        EntryType::Symlink => "symlink".to_owned(),
        EntryType::Char => "character device".to_owned(),
        EntryType::Block => "block device".to_owned(),
        EntryType::Fifo => "FIFO".to_owned(),
        EntryType::GNUSparse => "GNU sparse file".to_owned(),
        EntryType::Continuous => "contiguous file".to_owned(),
        other => format!("{other:?}"),
    }
}
