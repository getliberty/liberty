//! TOCTOU-free reader over an extracted `sanity dataset export` directory.
//!
//! Uses `rustix::fs::openat` with `O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC` for
//! subdirectories and `O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC | O_NOCTTY` plus
//! `fstat` for regular files, eliminating `read_dir` → `open` symlink/FIFO
//! TOCTOU races. Emits entries in `@sanity/export`'s canonical order
//! (`data.ndjson`, `assets.json`, `files/*`, `images/*`). `O(line + chunk)` memory.

use std::fs::File;
use std::ops::ControlFlow;
use std::os::fd::{AsFd, OwnedFd};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use liberty_core::{AssetFamily, ImportLimits};
use rustix::fs::{Dir, FileType as DirFileType, Mode, OFlags, openat};
use rustix::io::Errno;

use super::asset_map::stream_assets_json;
use super::entry::{ArchiveSink, parse_export_asset_file_name};
use super::limits::{BoundedEntryReader, CancelReader, SizeGuard};
use super::tar::{AssetStreamMeta, is_ndjson_name, read_ndjson_stream, stream_asset_body};
use crate::{Error, Result};

struct DirItem {
    name: String,
    kind: DirFileType,
}

/// Streams an already-opened export directory fd into `sink`.
/// `O(entries log entries)` to sort names; `O(line + chunk)` memory.
pub(super) fn read_directory<S: ArchiveSink>(
    root_fd: OwnedFd,
    limits: ImportLimits,
    cancel: &Arc<AtomicBool>,
    sink: &mut S,
) -> Result<()> {
    let root = resolve_export_root(root_fd)?;
    let items = list_sorted(&root)?;

    let ndjson = find_single_ndjson(&items)?;
    let ndjson_file = open_regular_at(&root, &ndjson.name)?;
    let ndjson_reader = CancelReader::new(ndjson_file, Arc::clone(cancel));
    if read_ndjson_stream(ndjson_reader, limits.max_document_bytes, None, cancel, sink)?.is_break()
    {
        return Ok(());
    }

    if let Some(assets_item) = items.iter().find(|item| item.name == "assets.json") {
        require_kind(assets_item, DirFileType::RegularFile)?;
        if stream_directory_assets_map(&root, &assets_item.name, limits, cancel, sink)?.is_break() {
            return Ok(());
        }
    }

    for family in [AssetFamily::File, AssetFamily::Image] {
        if let Some(sub) = items.iter().find(|item| item.name == family.cdn_segment()) {
            require_kind(sub, DirFileType::Directory)?;
            let sub_fd = open_dir_at(&root, &sub.name)?;
            if stream_asset_dir(&sub_fd, family, limits.max_entry_bytes, cancel, sink)?.is_break() {
                return Ok(());
            }
        }
    }
    Ok(())
}

/// Unwraps a single top-level `<export-name>/` subdirectory via `O_NOFOLLOW`
/// when `dir_fd` holds only that wrapper folder (`tar -xzf export.tar.gz`).
fn resolve_export_root(dir_fd: OwnedFd) -> Result<OwnedFd> {
    let items = list_sorted(&dir_fd)?;
    for item in &items {
        reject_special(item)?;
    }
    let has_root_content = items.iter().any(|item| {
        is_ndjson_name(&item.name)
            || item.name == "assets.json"
            || item.name == "images"
            || item.name == "files"
    });
    if !has_root_content && items.len() == 1 && items[0].kind == DirFileType::Directory {
        return open_dir_at(&dir_fd, &items[0].name);
    }
    Ok(dir_fd)
}

fn find_single_ndjson(items: &[DirItem]) -> Result<&DirItem> {
    let mut found: Option<&DirItem> = None;
    for item in items {
        reject_special(item)?;
        if !is_ndjson_name(&item.name) {
            continue;
        }
        require_kind(item, DirFileType::RegularFile)?;
        if let Some(first) = found {
            return Err(Error::DuplicateNdjson {
                first: first.name.clone(),
                second: item.name.clone(),
            });
        }
        found = Some(item);
    }
    found.ok_or(Error::MissingNdjson)
}

fn stream_directory_assets_map<S: ArchiveSink>(
    dir_fd: &OwnedFd,
    name: &str,
    limits: ImportLimits,
    cancel: &Arc<AtomicBool>,
    sink: &mut S,
) -> Result<ControlFlow<()>> {
    let file = open_regular_at(dir_fd, name)?;
    let declared = regular_size(&file, name)?;
    if declared > limits.max_entry_bytes {
        return Err(Error::EntryTooLarge {
            name: name.to_owned(),
            size: declared,
            limit: limits.max_entry_bytes,
        });
    }
    let guard = SizeGuard::new(name.to_owned(), limits.max_entry_bytes);
    let cancel_reader = CancelReader::new(file, Arc::clone(cancel));
    let bounded = BoundedEntryReader::new(cancel_reader, &guard);
    stream_assets_json(
        bounded,
        limits.max_document_bytes,
        None,
        Some(&guard),
        cancel,
        |key, fields, bytes| sink.on_asset_fields(key, fields, bytes),
    )
}

fn stream_asset_dir<S: ArchiveSink>(
    dir_fd: &OwnedFd,
    family: AssetFamily,
    max_entry_bytes: u64,
    cancel: &Arc<AtomicBool>,
    sink: &mut S,
) -> Result<ControlFlow<()>> {
    let items = list_sorted(dir_fd)?;
    for item in items {
        if cancel.load(Ordering::Acquire) {
            return Ok(ControlFlow::Break(()));
        }
        require_kind(&item, DirFileType::RegularFile)?;
        let logical = format!("{}/{}", family.cdn_segment(), item.name);
        let file = open_regular_at(dir_fd, &item.name)?;
        let declared = regular_size(&file, &logical)?;
        if declared > max_entry_bytes {
            return Err(Error::EntryTooLarge {
                name: logical,
                size: declared,
                limit: max_entry_bytes,
            });
        }
        if item.name.starts_with('.') {
            continue;
        }
        let id = parse_export_asset_file_name(family, &item.name).map_err(|source| {
            Error::InvalidAssetFileName {
                name: item.name.clone(),
                family,
                source,
            }
        })?;
        let guard = SizeGuard::new(logical.clone(), max_entry_bytes);
        let cancel_reader = CancelReader::new(file, Arc::clone(cancel));
        let bounded = BoundedEntryReader::new(cancel_reader, &guard);
        let meta = AssetStreamMeta {
            id,
            name: &logical,
            declared_size: declared,
        };
        if stream_asset_body(bounded, meta, None, &guard, cancel, sink)?.is_break() {
            return Ok(ControlFlow::Break(()));
        }
    }
    Ok(ControlFlow::Continue(()))
}

fn list_sorted(dir_fd: &OwnedFd) -> Result<Vec<DirItem>> {
    let mut dir = Dir::read_from(dir_fd.as_fd()).map_err(|errno| Error::Io {
        context: "reading export directory".to_owned(),
        source: std::io::Error::from(errno),
    })?;
    let mut items = Vec::new();
    for entry in &mut dir {
        let entry = entry.map_err(|errno| Error::Io {
            context: "reading export directory entry".to_owned(),
            source: std::io::Error::from(errno),
        })?;
        let raw = entry.file_name().to_bytes();
        if raw == b"." || raw == b".." {
            continue;
        }
        let name = std::str::from_utf8(raw).map_err(|err| Error::UnsafeEntryName {
            name: String::from_utf8_lossy(raw).into_owned(),
            reason: format!("directory entry name is not valid UTF-8: {err}"),
        })?;
        items.push(DirItem {
            name: name.to_owned(),
            kind: entry.file_type(),
        });
    }
    items.sort_unstable_by(|a, b| a.name.cmp(&b.name));
    Ok(items)
}

fn open_dir_at(parent: &OwnedFd, name: &str) -> Result<OwnedFd> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    openat(parent.as_fd(), name, flags, Mode::empty()).map_err(|errno| {
        if matches!(errno, Errno::LOOP | Errno::NOTDIR) {
            Error::UnsupportedEntryType {
                name: name.to_owned(),
                kind: "symlink or non-directory".to_owned(),
            }
        } else {
            Error::Io {
                context: format!("directory `{name}`"),
                source: std::io::Error::from(errno),
            }
        }
    })
}

fn open_regular_at(parent: &OwnedFd, name: &str) -> Result<File> {
    let flags =
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOCTTY;
    let fd = openat(parent.as_fd(), name, flags, Mode::empty()).map_err(|errno| {
        if errno == Errno::LOOP {
            Error::UnsupportedEntryType {
                name: name.to_owned(),
                kind: "symlink".to_owned(),
            }
        } else {
            Error::Io {
                context: format!("file `{name}`"),
                source: std::io::Error::from(errno),
            }
        }
    })?;
    let file = File::from(fd);
    let meta = file.metadata().map_err(|source| Error::Io {
        context: format!("metadata of `{name}`"),
        source,
    })?;
    if !meta.is_file() {
        return Err(Error::UnsupportedEntryType {
            name: name.to_owned(),
            kind: "non-regular file".to_owned(),
        });
    }
    Ok(file)
}

fn reject_special(item: &DirItem) -> Result<()> {
    match item.kind {
        DirFileType::RegularFile | DirFileType::Directory | DirFileType::Unknown => Ok(()),
        _ => Err(unsupported_kind(item)),
    }
}

/// Refuses special entries and an entry known to be another kind than
/// `wanted` (a regular file or a directory). An unknown kind passes: the
/// open that follows checks it.
fn require_kind(item: &DirItem, wanted: DirFileType) -> Result<()> {
    reject_special(item)?;
    if item.kind == wanted || item.kind == DirFileType::Unknown {
        return Ok(());
    }
    Err(unsupported_kind(item))
}

/// The refusal of `item` for its kind, the kind named in words.
fn unsupported_kind(item: &DirItem) -> Error {
    let kind = match item.kind {
        DirFileType::Symlink => "symlink".to_owned(),
        DirFileType::Directory => "directory".to_owned(),
        DirFileType::RegularFile => "regular file".to_owned(),
        other => format!("{other:?}"),
    };
    Error::UnsupportedEntryType {
        name: item.name.clone(),
        kind,
    }
}

fn regular_size(file: &File, context: &str) -> Result<u64> {
    let meta = file.metadata().map_err(|source| Error::Io {
        context: context.to_owned(),
        source,
    })?;
    Ok(meta.len())
}
