//! Pure URL parsing, origin/prefix extraction, sanitization, and asset path
//! validation helpers for [`super::SourceClient`].

use liberty_core::DatasetName;
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use url::Url;

use crate::mirror::{MirrorError, redact};

pub(super) fn parse_base_url(raw: &str, allow_loopback: bool) -> Result<Url, MirrorError> {
    let url =
        Url::parse(raw).map_err(|err| redact(err, MirrorError::InvalidUrl("malformed URL")))?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err(MirrorError::InvalidUrl(
            "credentials in URL are forbidden; use LIBERTY_MIRROR_SOURCE_TOKEN",
        ));
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(MirrorError::InvalidUrl(
            "source base URL must not contain query or fragment",
        ));
    }
    match url.scheme() {
        "https" => {}
        "http" if allow_loopback => {}
        "http" => {
            return Err(MirrorError::NetworkRefused(
                "HTTPS required (pass --allow-loopback only for local loopback)",
            ));
        }
        _ => return Err(MirrorError::InvalidUrl("URL scheme must be https or http")),
    }
    if url.host().is_none() {
        return Err(MirrorError::InvalidUrl("URL must include a host"));
    }
    Ok(url)
}

pub(super) fn path_prefix(url: &Url) -> String {
    url.path().trim_end_matches('/').to_owned()
}

pub(super) fn raw_url_path(raw: &str) -> Option<&str> {
    let (_, after_scheme) = raw.split_once("://")?;
    let path_start = after_scheme.find('/')?;
    let path_and_rest = &after_scheme[path_start..];
    let end = path_and_rest
        .find(['?', '#'])
        .unwrap_or(path_and_rest.len());
    Some(&path_and_rest[..end])
}

pub(super) fn is_allowed_asset_path(path: &str, prefix: &str) -> bool {
    let Some(rest) = path.strip_prefix(prefix) else {
        return false;
    };
    let Some(tail) = rest
        .strip_prefix("/images/")
        .or_else(|| rest.strip_prefix("/files/"))
    else {
        return false;
    };
    !tail.is_empty() && tail.split('/').all(is_safe_asset_segment)
}

const MAX_DECODE_PASSES: usize = 4;

fn is_safe_asset_segment(segment: &str) -> bool {
    if segment.is_empty() {
        return false;
    }
    let mut current = segment.as_bytes().to_vec();
    for _ in 0..MAX_DECODE_PASSES {
        if !is_safe_decoded_bytes(&current) {
            return false;
        }
        let Some(next) = decode_bytes_strict(&current) else {
            return false;
        };
        if next == current {
            return true;
        }
        current = next;
    }
    // Reject segments that still mutate after `MAX_DECODE_PASSES` nested encodings.
    false
}

fn is_safe_decoded_bytes(bytes: &[u8]) -> bool {
    if bytes.is_empty() || bytes == b"." || bytes == b".." {
        return false;
    }
    !bytes
        .iter()
        .any(|&b| matches!(b, b'/' | b'\\' | b'\0' | b';'))
}

fn decode_bytes_strict(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let pair = bytes.get(i + 1..i + 3)?;
            if !pair.iter().all(u8::is_ascii_hexdigit) {
                return None;
            }
            let hex = std::str::from_utf8(pair).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    Some(out)
}

pub(super) fn sanitize_url(url: &Url) -> String {
    let mut out = url.origin().ascii_serialization();
    let path = url.path().trim_end_matches('/');
    if !path.is_empty() {
        out.push_str(path);
    }
    out
}

pub(super) fn join_api_path(
    base: &Url,
    api_version: &str,
    route: &str,
    dataset: &DatasetName,
) -> Result<Url, MirrorError> {
    let version = api_version.trim_matches('/');
    if version.is_empty()
        || matches!(version, "." | "..")
        || !version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
    {
        return Err(MirrorError::InvalidUrl("invalid source API version"));
    }
    let encoded_ds = utf8_percent_encode(dataset.as_str(), NON_ALPHANUMERIC);
    let prefix = base.path().trim_end_matches('/');
    let mut url = base.clone();
    url.set_path(&format!("{prefix}/{version}/{route}/{encoded_ds}"));
    url.set_query(None);
    url.set_fragment(None);
    Ok(url)
}
