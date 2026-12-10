//! Logical validation and classification of archive entry names.
//!
//! Entry names are parsed purely as `/`-separated UTF-8 segments and never
//! converted into OS filesystem paths. Refuses traversal (`..`), leading `/`,
//! Windows drive letters (`C:`), backslashes, NUL bytes, empty segments,
//! empty non-directory names (`.`), and inconsistent top-level prefixes.

use liberty_core::AssetFamily;

use crate::{Error, Result};

/// Logical classification of a validated archive entry path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ClassifiedEntry {
    Ndjson,
    AssetsMap,
    Asset {
        family: AssetFamily,
        file_name: String,
    },
    Other,
}

/// Tracks whether an archive uses flat root paths (`data.ndjson`, `images/...`)
/// or a single consistent `<export-name>/` wrapper prefix, preventing mixed
/// prefixes like `foo/data.ndjson` + `bar/images/...`.
#[derive(Debug, Default)]
pub(super) enum RootLayout {
    #[default]
    Undecided,
    Flat,
    Prefixed(String),
}

impl RootLayout {
    /// Checks that `prefix` agrees with earlier content entries in this archive.
    pub(super) fn observe(&mut self, logical_name: &str, prefix: Option<&str>) -> Result<()> {
        match (&*self, prefix) {
            (Self::Undecided, None) => *self = Self::Flat,
            (Self::Undecided, Some(p)) => *self = Self::Prefixed(p.to_owned()),
            (Self::Flat, None) => {}
            (Self::Prefixed(expected), Some(actual)) if expected == actual => {}
            _ => {
                return Err(unsafe_name(
                    logical_name.to_owned(),
                    "inconsistent top-level directory prefix in archive",
                ));
            }
        }
        Ok(())
    }
}

/// Validates raw archive path bytes logically without ever constructing an OS
/// `Path`, returning the normalized logical name and its `/`-separated segments.
/// Allows empty normalized segments (`.` / `./`) only when `is_dir` is true.
/// `O(raw.len())` time and space.
pub(super) fn normalize_entry_name(raw: &[u8], is_dir: bool) -> Result<(String, Vec<String>)> {
    let display = String::from_utf8_lossy(raw).into_owned();
    let text = std::str::from_utf8(raw).map_err(|err| Error::UnsafeEntryName {
        name: display.clone(),
        reason: format!("entry name is not valid UTF-8: {err}"),
    })?;
    if text.as_bytes().contains(&0) {
        return Err(unsafe_name(display, "entry name contains NUL byte"));
    }
    if text.contains('\\') {
        return Err(unsafe_name(display, "entry name contains backslash"));
    }
    if text.starts_with('/') {
        return Err(unsafe_name(
            display,
            "entry name must be relative (leading `/` refused)",
        ));
    }
    let trimmed = text.trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(unsafe_name(display, "entry name is empty"));
    }
    let mut segments = Vec::new();
    for segment in trimmed.split('/') {
        match segment {
            ".." => {
                return Err(unsafe_name(
                    display,
                    "parent directory segment `..` is refused",
                ));
            }
            "" => return Err(unsafe_name(display, "empty path segment is refused")),
            "." => {}
            clean => segments.push(clean.to_owned()),
        }
    }
    if let Some(first) = segments.first()
        && is_windows_drive_prefix(first)
    {
        return Err(unsafe_name(
            display,
            "Windows drive-letter prefix is refused",
        ));
    }
    if segments.is_empty() && !is_dir {
        return Err(unsafe_name(
            display,
            "non-directory entry name resolves to empty path",
        ));
    }
    let normalized = segments.join("/");
    Ok((normalized, segments))
}

/// Classifies normalized path segments and returns the optional top-level
/// wrapper prefix alongside the [`ClassifiedEntry`]. Dotfiles inside `images/`
/// or `files/` (`.DS_Store`, `._*`) classify as [`ClassifiedEntry::Other`] so
/// they are size-checked and ignored. `O(1)`.
pub(super) fn classify_entry(segments: &[String]) -> (Option<&str>, ClassifiedEntry) {
    match segments {
        [name] if is_ndjson_name(name) => (None, ClassifiedEntry::Ndjson),
        [name] if name == "assets.json" => (None, ClassifiedEntry::AssetsMap),
        [dir, file] if dir == "images" && !file.starts_with('.') => (
            None,
            ClassifiedEntry::Asset {
                family: AssetFamily::Image,
                file_name: file.clone(),
            },
        ),
        [dir, file] if dir == "files" && !file.starts_with('.') => (
            None,
            ClassifiedEntry::Asset {
                family: AssetFamily::File,
                file_name: file.clone(),
            },
        ),
        [prefix, name] if is_ndjson_name(name) => (Some(prefix.as_str()), ClassifiedEntry::Ndjson),
        [prefix, name] if name == "assets.json" => {
            (Some(prefix.as_str()), ClassifiedEntry::AssetsMap)
        }
        [prefix, dir, file] if dir == "images" && !file.starts_with('.') => (
            Some(prefix.as_str()),
            ClassifiedEntry::Asset {
                family: AssetFamily::Image,
                file_name: file.clone(),
            },
        ),
        [prefix, dir, file] if dir == "files" && !file.starts_with('.') => (
            Some(prefix.as_str()),
            ClassifiedEntry::Asset {
                family: AssetFamily::File,
                file_name: file.clone(),
            },
        ),
        _ => (None, ClassifiedEntry::Other),
    }
}

/// Whether `name` is a non-hidden `.ndjson` file name.
pub(in crate::archive) fn is_ndjson_name(name: &str) -> bool {
    !name.starts_with('.') && name.ends_with(".ndjson")
}

fn is_windows_drive_prefix(segment: &str) -> bool {
    let bytes = segment.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

fn unsafe_name(name: String, reason: &str) -> Error {
    Error::UnsafeEntryName {
        name,
        reason: reason.to_owned(),
    }
}
