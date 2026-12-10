//! Untrusted tar stream driver over `tar::Archive::entries()?.raw(true)`.
//!
//! `raw(true)` ensures PAX (`x`/`g`), GNU long-name (`L`), GNU long-link (`K`),
//! and GNU sparse (`S`) headers are inspected and size-capped BEFORE any bytes
//! are allocated, and verifies `pax_size == header_size` so `raw(true)` cannot
//! be tricked into smuggling tar headers inside a file body.
//! `O(archive_bytes)` time, `O(line + chunk)` memory.

use std::io::Read;
use std::ops::ControlFlow;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use liberty_core::ImportLimits;
use tar::{Archive, Entry, EntryType};

use super::io::{AssetStreamMeta, map_io, read_ndjson_stream, stream_asset_body};
use super::meta::{
    PendingMeta, describe_entry_type, parse_pax_meta, read_meta_payload, validate_pax_global,
    verify_entry_size,
};
use super::path::{ClassifiedEntry, RootLayout, classify_entry, normalize_entry_name};
use crate::archive::asset_map::stream_assets_json;
use crate::archive::entry::{ArchiveSink, AssetSection, SectionSink, parse_export_asset_file_name};
use crate::archive::limits::{BoundedEntryReader, RatioGuard, SizeGuard};
use crate::{Error, Result};

struct TarState<'a> {
    limits: ImportLimits,
    ratio: Option<&'a RatioGuard>,
    cancel: &'a Arc<AtomicBool>,
    seen_ndjson: Option<String>,
    seen_assets_map: Option<String>,
    layout: RootLayout,
    pending: PendingMeta,
}

/// Streams a tar archive entry by entry via `raw(true)` into `sink`.
/// `O(archive_bytes)` time, `O(line + chunk)` memory.
pub(in crate::archive) fn read_tar_stream<R: Read, S: SectionSink>(
    reader: R,
    limits: ImportLimits,
    ratio: Option<&RatioGuard>,
    cancel: &Arc<AtomicBool>,
    sink: &mut S,
) -> Result<()> {
    let mut archive = Archive::new(reader);
    let entries = archive
        .entries()
        .map_err(|source| map_io(source, "tar header", ratio))?
        .raw(true);
    let mut state = TarState {
        limits,
        ratio,
        cancel,
        seen_ndjson: None,
        seen_assets_map: None,
        layout: RootLayout::Undecided,
        pending: PendingMeta::default(),
    };

    for entry_res in entries {
        if state.cancel.load(Ordering::Acquire) {
            return Ok(());
        }
        let entry = match entry_res {
            Ok(entry) => entry,
            Err(source) => {
                if state.cancel.load(Ordering::Acquire) {
                    tracing::debug!(?source, "tar entry iteration stopped after cancellation");
                    return Ok(());
                }
                return Err(map_io(source, "tar entry header", state.ratio));
            }
        };
        if process_raw_entry(&mut state, entry, sink)?.is_break() {
            return Ok(());
        }
    }
    finish_tar_stream(&state, archive.into_inner())
}

fn finish_tar_stream(state: &TarState<'_>, reader: impl Read) -> Result<()> {
    if state.cancel.load(Ordering::Acquire) {
        return Ok(());
    }
    if let Some(err) = state.ratio.and_then(RatioGuard::take_error) {
        return Err(err);
    }
    if !state.pending.is_empty() {
        return Err(Error::MalformedTar {
            message: "dangling PAX or GNU metadata header at end of tar archive".to_owned(),
        });
    }
    if state.seen_ndjson.is_none() {
        return Err(Error::MissingNdjson);
    }
    super::trailer::finish(reader, state.ratio, state.cancel)
}

fn process_raw_entry<R: Read, S: SectionSink>(
    state: &mut TarState<'_>,
    entry: Entry<'_, R>,
    sink: &mut S,
) -> Result<ControlFlow<()>> {
    let kind = entry.header().entry_type();
    match kind {
        EntryType::GNULongName => {
            if state.pending.has_gnu_long_name {
                return Err(Error::MalformedTar {
                    message: "consecutive duplicate GNU long-name (`L`) headers".to_owned(),
                });
            }
            let mut bytes = read_meta_payload(entry, "<GNU long name>", state.ratio)?;
            while bytes.last() == Some(&0) {
                bytes.pop();
            }
            state.pending.has_gnu_long_name = true;
            state.pending.gnu_long_name = Some(bytes);
            Ok(ControlFlow::Continue(()))
        }
        EntryType::GNULongLink => Err(Error::UnsupportedEntryType {
            name: "<GNU long link>".to_owned(),
            kind: "GNU long link".to_owned(),
        }),
        EntryType::XHeader => {
            if state.pending.has_pax {
                return Err(Error::MalformedTar {
                    message: "consecutive duplicate PAX extended (`x`) headers".to_owned(),
                });
            }
            let bytes = read_meta_payload(entry, "<PAX extended header>", state.ratio)?;
            parse_pax_meta(&bytes, &mut state.pending)?;
            state.pending.has_pax = true;
            Ok(ControlFlow::Continue(()))
        }
        EntryType::XGlobalHeader => {
            let bytes = read_meta_payload(entry, "<PAX global header>", state.ratio)?;
            validate_pax_global(&bytes)?;
            Ok(ControlFlow::Continue(()))
        }
        EntryType::Directory => {
            let meta = state.pending.take_for(&entry);
            let (logical_name, _) = normalize_entry_name(&meta.raw_path, true)?;
            verify_entry_size(&logical_name, meta.header_size, meta.pax_size, Some(0))?;
            Ok(ControlFlow::Continue(()))
        }
        other if other.is_file() => dispatch_regular(state, entry, sink),
        other => {
            let meta = state.pending.take_for(&entry);
            let name = String::from_utf8_lossy(&meta.raw_path).into_owned();
            Err(Error::UnsupportedEntryType {
                name,
                kind: describe_entry_type(other),
            })
        }
    }
}

struct RegularEntry<'a> {
    logical_name: String,
    prefix: Option<&'a str>,
    header_size: u64,
    pax_size: Option<u64>,
}

fn dispatch_regular<R: Read, S: SectionSink>(
    state: &mut TarState<'_>,
    entry: Entry<'_, R>,
    sink: &mut S,
) -> Result<ControlFlow<()>> {
    let meta = state.pending.take_for(&entry);
    let (logical_name, segments) = normalize_entry_name(&meta.raw_path, false)?;
    let (prefix, classified) = classify_entry(&segments);
    let info = RegularEntry {
        logical_name,
        prefix,
        header_size: meta.header_size,
        pax_size: meta.pax_size,
    };
    let early = match (&state.seen_ndjson, &classified) {
        (None, ClassifiedEntry::AssetsMap) => Some(AssetSection::Fields),
        (None, ClassifiedEntry::Asset { .. }) => Some(AssetSection::Files),
        _ => None,
    };
    let sink = sink.section(early);
    match classified {
        ClassifiedEntry::Ndjson => {
            verify_entry_size(&info.logical_name, info.header_size, info.pax_size, None)?;
            if let Some(first) = state.seen_ndjson.as_ref() {
                return Err(Error::DuplicateNdjson {
                    first: first.clone(),
                    second: info.logical_name,
                });
            }
            state.layout.observe(&info.logical_name, info.prefix)?;
            state.seen_ndjson = Some(info.logical_name);
            read_ndjson_stream(
                entry,
                state.limits.max_document_bytes,
                state.ratio,
                state.cancel,
                sink,
            )
        }
        ClassifiedEntry::AssetsMap => dispatch_assets_map(state, entry, info, sink),
        ClassifiedEntry::Asset { family, file_name } => {
            dispatch_asset(state, entry, &info, family, file_name, sink)
        }
        ClassifiedEntry::Other => {
            verify_entry_size(
                &info.logical_name,
                info.header_size,
                info.pax_size,
                Some(state.limits.max_entry_bytes),
            )?;
            Ok(ControlFlow::Continue(()))
        }
    }
}

fn dispatch_assets_map<R: Read, S: ArchiveSink>(
    state: &mut TarState<'_>,
    entry: Entry<'_, R>,
    info: RegularEntry<'_>,
    sink: &mut S,
) -> Result<ControlFlow<()>> {
    if let Some(first) = state.seen_assets_map.as_ref() {
        return Err(Error::DuplicateAssetsMap {
            first: first.clone(),
            second: info.logical_name,
        });
    }
    state.layout.observe(&info.logical_name, info.prefix)?;
    verify_entry_size(
        &info.logical_name,
        info.header_size,
        info.pax_size,
        Some(state.limits.max_entry_bytes),
    )?;
    state.seen_assets_map = Some(info.logical_name.clone());
    let guard = SizeGuard::new(info.logical_name, state.limits.max_entry_bytes);
    let bounded = BoundedEntryReader::new(entry, &guard);
    stream_assets_json(
        bounded,
        state.limits.max_document_bytes,
        state.ratio,
        Some(&guard),
        state.cancel,
        |key, fields, bytes| sink.on_asset_fields(key, fields, bytes),
    )
}

fn dispatch_asset<R: Read, S: ArchiveSink>(
    state: &mut TarState<'_>,
    entry: Entry<'_, R>,
    info: &RegularEntry<'_>,
    family: liberty_core::AssetFamily,
    file_name: String,
    sink: &mut S,
) -> Result<ControlFlow<()>> {
    state.layout.observe(&info.logical_name, info.prefix)?;
    verify_entry_size(
        &info.logical_name,
        info.header_size,
        info.pax_size,
        Some(state.limits.max_entry_bytes),
    )?;
    let id = parse_export_asset_file_name(family, &file_name).map_err(|source| {
        Error::InvalidAssetFileName {
            name: file_name,
            family,
            source,
        }
    })?;
    let guard = SizeGuard::new(info.logical_name.clone(), state.limits.max_entry_bytes);
    let bounded = BoundedEntryReader::new(entry, &guard);
    let meta = AssetStreamMeta {
        id,
        name: &info.logical_name,
        declared_size: info.header_size,
    };
    stream_asset_body(bounded, meta, state.ratio, &guard, state.cancel, sink)
}
