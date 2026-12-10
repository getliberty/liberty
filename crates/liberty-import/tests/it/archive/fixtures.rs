//! Synthetic archive builders shared by the archive integration tests.

use std::io::Write as _;

use flate2::Compression;
use flate2::write::GzEncoder;
use liberty_assets::ExportedAssetFields;
use liberty_core::{AssetId, ImportLimits, Limits};
use liberty_import::{ArchiveEntry, ArchiveReader, Error};
use liberty_store::AssetFieldKey;
use tar::{Builder, EntryType, Header};

pub(super) const IMG_SHA1: &str = "928ac96d53b0c9049836c86ff25fd3c009039a16";
pub(super) const FILE_SHA1: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
pub(super) const MP4_SHA1: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

pub(super) fn img_id() -> AssetId {
    format!("image-{IMG_SHA1}-800x600-jpg").parse().unwrap()
}

pub(super) fn pdf_id() -> AssetId {
    format!("file-{FILE_SHA1}-pdf").parse().unwrap()
}

pub(super) fn mp4_id() -> AssetId {
    format!("file-{MP4_SHA1}-mp4").parse().unwrap()
}

pub(super) fn default_limits() -> ImportLimits {
    Limits::DEFAULT.import
}

pub(super) fn build_tar(entries: &[(&str, EntryType, &[u8])]) -> Vec<u8> {
    let mut builder = Builder::new(Vec::new());
    for (name, kind, body) in entries {
        let mut header = Header::new_gnu();
        header.set_entry_type(*kind);
        header.set_size(if *kind == EntryType::Regular {
            body.len() as u64
        } else {
            0
        });
        header.set_mode(if *kind == EntryType::Directory {
            0o755
        } else {
            0o644
        });
        header.set_cksum();
        builder.append_data(&mut header, name, *body).unwrap();
    }
    builder.into_inner().unwrap()
}

/// Builds a tar with a raw header path (including `..`, leading `/`, `\`, or NUL)
/// that `tar::Builder::append_data` itself would reject.
pub(super) fn build_raw_path_tar(
    raw_name: &[u8],
    kind: EntryType,
    declared_size: u64,
    body: &[u8],
) -> Vec<u8> {
    let mut header = Header::new_gnu();
    header.set_entry_type(kind);
    header.set_size(declared_size);
    header.set_mode(0o644);
    let gnu = header.as_gnu_mut().unwrap();
    let slot = &mut gnu.name;
    slot.fill(0);
    slot[..raw_name.len()].copy_from_slice(raw_name);
    if kind == EntryType::GNUSparse {
        let real_size = b"00000000000\0";
        header.as_mut_bytes()[483..483 + real_size.len()].copy_from_slice(real_size);
    }
    header.set_cksum();

    let mut out = Vec::with_capacity(1536 + body.len());
    out.extend_from_slice(header.as_bytes());
    out.extend_from_slice(body);
    let rem = body.len() % 512;
    if rem != 0 {
        out.resize(out.len() + (512 - rem), 0);
    }
    out.resize(out.len() + 1024, 0);
    out
}

/// Builds a single 512-byte tar header + padded payload (without EOF trailer),
/// so multi-entry hostile tar streams (PAX, GNU long-name, dangling metadata)
/// can be concatenated directly.
pub(super) fn raw_tar_block(name: &[u8], kind: EntryType, size: u64, body: &[u8]) -> Vec<u8> {
    let mut header = Header::new_gnu();
    header.set_entry_type(kind);
    header.set_size(size);
    header.set_mode(0o644);
    let slot = &mut header.as_gnu_mut().unwrap().name;
    slot.fill(0);
    slot[..name.len()].copy_from_slice(name);
    header.set_cksum();
    let mut out = Vec::new();
    out.extend_from_slice(header.as_bytes());
    out.extend_from_slice(body);
    let rem = body.len() % 512;
    if rem != 0 {
        out.resize(out.len() + (512 - rem), 0);
    }
    out
}

/// Formats one PAX `key=value` record with its exact self-inclusive length prefix.
pub(super) fn pax_record(kv: &str) -> Vec<u8> {
    let mut len = kv.len() + 3;
    loop {
        let candidate = format!("{len} {kv}\n");
        if candidate.len() == len {
            return candidate.into_bytes();
        }
        len = candidate.len();
    }
}

pub(super) fn gzip_bytes(data: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(data).unwrap();
    encoder.finish().unwrap()
}

#[derive(Debug, PartialEq)]
pub(super) enum Collected {
    Doc(u64, String),
    AssetFields(AssetFieldKey, ExportedAssetFields),
    Asset(AssetId, Vec<u8>),
}

pub(super) fn drain(mut reader: ArchiveReader) -> Result<Vec<Collected>, Error> {
    let mut out = Vec::new();
    while let Some(entry) = reader.next_blocking() {
        match entry? {
            ArchiveEntry::Document { line, raw, .. } => out.push(Collected::Doc(line, raw)),
            ArchiveEntry::AssetFields { key, fields } => {
                out.push(Collected::AssetFields(key, fields));
            }
            ArchiveEntry::Asset { id, body, .. } => {
                let bytes = body.collect_bytes_blocking()?;
                out.push(Collected::Asset(id, bytes));
            }
        }
    }
    Ok(out)
}
