//! `_sanityAsset` pointer URI parsing (Q8 remote refusal) and literal CDN URL
//! counting (Q7, without rewriting).

use liberty_core::{AssetFamily, AssetId, AssetIdError};

use super::pointer::{PathSegment, format_path};
use crate::archive::parse_export_asset_file_name;
use crate::{Error, Result};

/// The writer refuses the first remote pointer. Offline inspection records
/// the affected document and keeps checking its other local pointers.
pub(crate) enum RemoteAssets {
    Refuse,
    Count(u64),
}

impl RemoteAssets {
    pub(super) fn resolve(
        &mut self,
        value: &liberty_value::Value,
        path: &[PathSegment<'_>],
    ) -> Result<Option<AssetId>> {
        let Some(pointer) = value.as_str() else {
            return Err(Error::InvalidAssetPointer {
                path: format_path(path),
                reason: "`_sanityAsset` must be a string".to_owned(),
            });
        };
        match (self, parse_sanity_asset_pointer(pointer, path)) {
            (_, Ok(id)) => Ok(Some(id)),
            (Self::Count(count), Err(Error::RemoteAssetPointer { .. })) => {
                *count += 1;
                Ok(None)
            }
            (_, Err(error)) => Err(error),
        }
    }
}

/// Parses `<image|file>@file://./<images|files>/<name>`, refusing remote URLs
/// (Q8) and traversal paths. `O(pointer.len())`.
fn parse_sanity_asset_pointer(pointer: &str, path: &[PathSegment<'_>]) -> Result<AssetId> {
    let Some((family_str, uri)) = pointer.split_once('@') else {
        return Err(invalid_pointer(
            path,
            "expected `<image|file>@file://./<images|files>/<name>`",
        ));
    };
    let family = match family_str {
        "image" => AssetFamily::Image,
        "file" => AssetFamily::File,
        _ => {
            return Err(invalid_pointer(
                path,
                "asset pointer prefix must be `image@` or `file@`",
            ));
        }
    };
    let Some((scheme, rest)) = uri.split_once("://") else {
        return Err(invalid_pointer(path, "missing URI scheme `://`"));
    };
    if scheme.is_empty() || !scheme.bytes().all(|b| b.is_ascii_alphabetic()) {
        return Err(invalid_pointer(path, "invalid URI scheme"));
    }
    if !scheme.eq_ignore_ascii_case("file") {
        return Err(Error::RemoteAssetPointer {
            path: format_path(path),
        });
    }
    let expected_prefix = format!("./{}/", family.cdn_segment());
    let Some(file_name) = rest.strip_prefix(&expected_prefix) else {
        return Err(invalid_pointer(
            path,
            &format!("expected relative archive path `{expected_prefix}<file>`"),
        ));
    };
    if file_name.is_empty()
        || file_name.contains('/')
        || file_name.contains('\\')
        || file_name.as_bytes().contains(&0)
        || file_name == "."
        || file_name == ".."
    {
        return Err(invalid_pointer(
            path,
            "asset pointer file name must be a single relative file name",
        ));
    }
    // The parser error includes the supplied filename, which can contain private URL data.
    parse_export_asset_file_name(family, file_name)
        .map_err(|error| invalid_pointer(path, asset_name_fault(&error)))
}

fn asset_name_fault(error: &AssetIdError) -> &'static str {
    match error {
        AssetIdError::InvalidExtension(_) => "invalid asset file extension",
        AssetIdError::InvalidHash(_)
        | AssetIdError::NotHexDigest { .. }
        | AssetIdError::NotSha1(_) => "invalid asset digest",
        AssetIdError::NotImage(_) => "expected an image asset",
        AssetIdError::Malformed(_) | AssetIdError::MalformedPath { .. } => {
            "invalid asset file name"
        }
    }
}

/// Counts literal occurrences of any host in `hosts` following `//` in `text`
/// without mutating `text` (Q7). Trailing dots on FQDN hostnames are trimmed.
/// `O(text.len() * hosts.len())`, zero allocations.
pub(super) fn count_literal_cdn_urls(text: &str, hosts: &[&str]) -> usize {
    if hosts.is_empty() || !text.contains("//") {
        return 0;
    }
    let mut count = 0_usize;
    let mut rest = text;
    while let Some(pos) = rest.find("//") {
        let after = &rest[pos + 2..];
        let host_end = after
            .find(|c: char| {
                matches!(
                    c,
                    '/' | '?' | '#' | ':' | '"' | '\'' | ')' | ']' | '>' | ','
                ) || c.is_whitespace()
            })
            .unwrap_or(after.len());
        let host = after[..host_end].trim_end_matches('.');
        if hosts.iter().any(|target| host.eq_ignore_ascii_case(target)) {
            count = count.saturating_add(1);
        }
        rest = &after[host_end..];
    }
    count
}

fn invalid_pointer(path: &[PathSegment<'_>], reason: &str) -> Error {
    Error::InvalidAssetPointer {
        path: format_path(path),
        reason: reason.to_owned(),
    }
}
