//! Shared streaming helpers: bounded NDJSON line streaming, chunked asset body
//! streaming, header peeking, container header checksums.

use std::io::{BufRead, BufReader, Read};
use std::ops::ControlFlow;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use liberty_core::AssetId;

use crate::archive::entry::ArchiveSink;
use crate::archive::limits::{BoundedEntryReader, RatioGuard, SizeGuard};
use crate::{Error, Result};

/// Chunk size when streaming asset file bytes (`O(chunk)` memory per asset).
pub(in crate::archive) const ASSET_CHUNK_BYTES: usize = 64 * 1024;

/// Streams `data.ndjson` line by line in `O(line)` memory, enforcing
/// `max_document_bytes`, valid UTF-8, and refusal of `U+0000`.
pub(in crate::archive) fn read_ndjson_stream<R: Read, S: ArchiveSink>(
    reader: R,
    max_document_bytes: u64,
    ratio: Option<&RatioGuard>,
    cancel: &Arc<AtomicBool>,
    sink: &mut S,
) -> Result<ControlFlow<()>> {
    let mut buffered = BufReader::new(reader);
    let mut line_buf = Vec::new();
    let mut line_no = 0_u64;
    let mut offset = 0_u64;
    loop {
        if cancel.load(Ordering::Acquire) {
            return Ok(ControlFlow::Break(()));
        }
        line_no = line_no.saturating_add(1);
        let consumed = match read_bounded_line(
            &mut buffered,
            &mut line_buf,
            max_document_bytes,
            line_no,
            ratio,
        ) {
            Ok(Some(n)) => n,
            Ok(None) => return Ok(ControlFlow::Continue(())),
            Err(err) => {
                if cancel.load(Ordering::Acquire) {
                    tracing::debug!(?err, "NDJSON stream stopped after cancellation");
                    return Ok(ControlFlow::Break(()));
                }
                return Err(err);
            }
        };
        let line_offset = offset;
        offset = offset.saturating_add(consumed);
        if line_buf.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        if line_buf.contains(&0) {
            return Err(Error::NulByteInDocument { line: line_no });
        }
        let text =
            std::str::from_utf8(&line_buf).map_err(|source| Error::InvalidUtf8InDocument {
                line: line_no,
                source,
            })?;
        if sink
            .on_document(line_no, line_offset, text.to_owned())?
            .is_break()
        {
            return Ok(ControlFlow::Break(()));
        }
    }
}

/// Reads one line into `buf` without allocating past `max_bytes + 1` (stripping
/// trailing `\r` on CRLF lines before enforcing `max_bytes`). `O(line)` memory.
fn read_bounded_line<R: BufRead>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    max_bytes: u64,
    line_no: u64,
    ratio: Option<&RatioGuard>,
) -> Result<Option<u64>> {
    buf.clear();
    let mut consumed = 0_u64;
    loop {
        let available = fill_line_buf(reader, line_no, ratio)?;
        if available.is_empty() {
            if (buf.len() as u64) > max_bytes {
                return Err(Error::DocumentTooLarge {
                    line: line_no,
                    size: buf.len() as u64,
                    limit: max_bytes,
                });
            }
            return Ok((consumed > 0).then_some(consumed));
        }
        let (take, found_newline) = append_line_chunk(available, buf, max_bytes, line_no)?;
        reader.consume(take);
        consumed = consumed.saturating_add(take as u64);
        if found_newline {
            return Ok(Some(consumed));
        }
    }
}

fn fill_line_buf<'a, R: BufRead>(
    reader: &'a mut R,
    line_no: u64,
    ratio: Option<&RatioGuard>,
) -> Result<&'a [u8]> {
    reader.fill_buf().map_err(|source| {
        if let Some(err) = ratio.and_then(RatioGuard::take_error) {
            return err;
        }
        Error::Io {
            context: format!("NDJSON line {line_no}"),
            source,
        }
    })
}

fn append_line_chunk(
    available: &[u8],
    buf: &mut Vec<u8>,
    max_bytes: u64,
    line_no: u64,
) -> Result<(usize, bool)> {
    let (take, found_newline) = match available.iter().position(|&b| b == b'\n') {
        Some(pos) => (pos + 1, true),
        None => (available.len(), false),
    };
    let mut payload = &available[..if found_newline { take - 1 } else { take }];
    if found_newline {
        if let Some(stripped) = payload.strip_suffix(b"\r") {
            payload = stripped;
        } else if payload.is_empty() && buf.last() == Some(&b'\r') {
            buf.pop();
        }
    }
    let next_size = (buf.len() as u64).saturating_add(payload.len() as u64);
    let limit_now = if !found_newline && payload.ends_with(b"\r") {
        max_bytes.saturating_add(1)
    } else {
        max_bytes
    };
    if next_size > limit_now {
        return Err(Error::DocumentTooLarge {
            line: line_no,
            size: next_size,
            limit: max_bytes,
        });
    }
    buf.extend_from_slice(payload);
    Ok((take, found_newline))
}

/// Descriptor for one asset entry streamed by [`stream_asset_body`].
pub(in crate::archive) struct AssetStreamMeta<'a> {
    pub(in crate::archive) id: AssetId,
    pub(in crate::archive) name: &'a str,
    pub(in crate::archive) declared_size: u64,
}

// Even an empty file needs a one-byte probe for growth.
fn asset_chunk_bytes(declared: u64) -> usize {
    let Ok(bytes) = usize::try_from(declared) else {
        // Sizes wider than usize necessarily exceed the chunk cap.
        return ASSET_CHUNK_BYTES;
    };
    bytes.clamp(1, ASSET_CHUNK_BYTES)
}

/// Streams one asset entry in chunks of at most `ASSET_CHUNK_BYTES`.
/// `O(entry_bytes)` time, `O(min(entry_bytes + 1, ASSET_CHUNK_BYTES))` memory.
pub(in crate::archive) fn stream_asset_body<R: Read, S: ArchiveSink>(
    mut reader: BoundedEntryReader<R>,
    meta: AssetStreamMeta<'_>,
    ratio: Option<&RatioGuard>,
    size_guard: &SizeGuard,
    cancel: &Arc<AtomicBool>,
    sink: &mut S,
) -> Result<ControlFlow<()>> {
    if sink
        .on_asset_start(meta.id, meta.name.to_owned(), meta.declared_size)?
        .is_break()
    {
        return Ok(ControlFlow::Break(()));
    }
    let mut chunk_buf = vec![0_u8; asset_chunk_bytes(meta.declared_size)];
    loop {
        if cancel.load(Ordering::Acquire) {
            return Ok(ControlFlow::Break(()));
        }
        let n = match reader.read_asset_chunk(&mut chunk_buf, meta.declared_size) {
            Ok(0) => break,
            Ok(n) => n,
            Err(source) => {
                if cancel.load(Ordering::Acquire) {
                    tracing::debug!(
                        ?source,
                        name = meta.name,
                        "asset body read stopped after cancellation"
                    );
                    return Ok(ControlFlow::Break(()));
                }
                if let Some(err) = ratio.and_then(RatioGuard::take_error) {
                    return Err(err);
                }
                if let Some(err) = size_guard.take_error() {
                    return Err(err);
                }
                return Err(Error::Io {
                    context: format!("asset `{}`", meta.name),
                    source,
                });
            }
        };
        if sink.on_asset_chunk(&chunk_buf[..n])?.is_break() {
            return Ok(ControlFlow::Break(()));
        }
    }
    sink.on_asset_end()
}

pub(in crate::archive) fn peek_bytes<R: Read>(
    reader: &mut R,
    limit: usize,
    ratio: Option<&RatioGuard>,
) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(limit);
    let mut buf = [0_u8; 512];
    while out.len() < limit {
        let want = (limit - out.len()).min(buf.len());
        let n = reader
            .read(&mut buf[..want])
            .map_err(|source| map_io(source, "archive header", ratio))?;
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n]);
    }
    Ok(out)
}

/// True when `bytes` begin with the two-byte gzip magic header (`\x1f\x8b`).
pub(in crate::archive) fn is_gzip_magic(bytes: &[u8]) -> bool {
    bytes.len() >= 2 && bytes[0] == 0x1f && bytes[1] == 0x8b
}

/// True when `header` is a valid 512-byte tar header: ALWAYS verifies the
/// standard header checksum (for both `ustar` and V7 tars) so bare NDJSON
/// containing `"ustar "` at offset 257 is never misclassified. `O(1)`, zero alloc.
pub(in crate::archive) fn is_tar_header(header: &[u8]) -> bool {
    header.len() >= 512 && valid_tar_checksum(&header[..512])
}

fn valid_tar_checksum(block: &[u8]) -> bool {
    let field = &block[148..156];
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    let Ok(text) = std::str::from_utf8(&field[..end]) else {
        return false;
    };
    let text = text.trim();
    if text.is_empty() {
        return false;
    }
    let Ok(expected) = u32::from_str_radix(text, 8) else {
        return false;
    };
    let mut sum = 0_u32;
    for (idx, &byte) in block.iter().enumerate() {
        let value = if (148..156).contains(&idx) {
            u32::from(b' ')
        } else {
            u32::from(byte)
        };
        sum = sum.saturating_add(value);
    }
    expected != 0 && sum == expected
}

pub(super) fn map_io(source: std::io::Error, context: &str, ratio: Option<&RatioGuard>) -> Error {
    if let Some(err) = ratio.and_then(RatioGuard::take_error) {
        return err;
    }
    Error::Io {
        context: context.to_owned(),
        source,
    }
}

#[cfg(test)]
mod tests {
    use super::{ASSET_CHUNK_BYTES, BoundedEntryReader, SizeGuard, asset_chunk_bytes};

    #[test]
    fn small_buffers_still_detect_growth_of_an_empty_file() {
        assert_eq!(asset_chunk_bytes(4096), 4096);
        assert_eq!(asset_chunk_bytes(u64::MAX), ASSET_CHUNK_BYTES);
        let guard = SizeGuard::new("empty.bin".to_owned(), 1024);
        let mut reader = BoundedEntryReader::new(&b"x"[..], &guard);
        let mut chunk = vec![0; asset_chunk_bytes(0)];
        let error = reader
            .read_asset_chunk(&mut chunk, 0)
            .expect_err("file grew");
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    }
}
