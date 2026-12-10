//! `Content-Disposition` for `dl=` and vanity names (RFC 6266 / RFC 8187).
//!
//! A name reaches a header only through [`render`], which removes CR, LF,
//! quotes, path separators and every control or bidi-formatting character,
//! bounds the length and writes `filename="<ascii>"; filename*=UTF-8''<pct>`.
//! Cost: O(name length), capped at [`MAX_NAME_CHARS`].

use http::HeaderValue;
use http::header::InvalidHeaderValue;
use liberty_image::params::Download;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};

/// Longest file name written to a header, in characters.
const MAX_NAME_CHARS: usize = 200;

/// Longest extension kept when a longer name is cut.
const MAX_EXT_CHARS: usize = 16;

/// RFC 8187 `attr-char`: everything else is percent-encoded.
const ATTR_CHAR: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'!')
    .remove(b'#')
    .remove(b'$')
    .remove(b'&')
    .remove(b'+')
    .remove(b'-')
    .remove(b'.')
    .remove(b'^')
    .remove(b'_')
    .remove(b'`')
    .remove(b'|')
    .remove(b'~');

/// The disposition type of a response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    /// Show in the browser.
    Inline,
    /// Save to disk.
    Attachment,
}

/// The names a request supplies for the download.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Naming<'a> {
    /// `dl` (`None`: not requested).
    pub download: Option<&'a Download>,
    /// The vanity path segment (`/images/…/<sha1>-WxH.ext/<vanity>`).
    pub vanity: Option<&'a str>,
    /// The asset's original file name.
    pub original: Option<&'a str>,
}

impl Naming<'_> {
    /// The header, or `None` for an inline response with no name.
    ///
    /// `dl` always makes an attachment (`forced` does too: active content);
    /// the name is `dl=<name>`, else the original name for a bare `dl`, else
    /// the vanity segment, else the original name of a forced attachment.
    pub(super) fn render(&self, forced: bool) -> Result<Option<HeaderValue>, InvalidHeaderValue> {
        let attachment = forced || self.download.is_some();
        let candidates = match self.download {
            Some(Download::Named(name)) => [Some(name.as_str()), self.original, self.vanity],
            Some(Download::Original) => [self.original, self.vanity, None],
            None if attachment => [self.vanity, self.original, None],
            None => [self.vanity, None, None],
        };
        let name = candidates
            .into_iter()
            .flatten()
            .map(sanitize)
            .find(|n| !n.is_empty());
        let kind = if attachment {
            Kind::Attachment
        } else {
            Kind::Inline
        };
        match (kind, name) {
            (Kind::Inline, None) => Ok(None),
            (kind, name) => render(kind, name.as_deref()).map(Some),
        }
    }
}

/// The header value for `kind` and an already clean `name`.
fn render(kind: Kind, name: Option<&str>) -> Result<HeaderValue, InvalidHeaderValue> {
    let mut out = String::from(match kind {
        Kind::Inline => "inline",
        Kind::Attachment => "attachment",
    });
    if let Some(name) = name {
        out.push_str("; filename=\"");
        out.extend(
            name.chars()
                .map(|c| if is_plain_ascii(c) { c } else { '_' }),
        );
        out.push_str("\"; filename*=UTF-8''");
        out.extend(utf8_percent_encode(name, ATTR_CHAR));
    }
    HeaderValue::try_from(out)
}

/// Printable ASCII that needs no escaping inside a quoted `filename`.
const fn is_plain_ascii(c: char) -> bool {
    matches!(c, ' '..='~') && !matches!(c, '"' | '\\' | '%')
}

/// Removes what must never reach a header or a save dialog.
fn sanitize(name: &str) -> String {
    let clean: String = name
        .chars()
        .filter(|&c| c != '"' && !is_invisible(c))
        .map(|c| if matches!(c, '/' | '\\') { '_' } else { c })
        .collect();
    let clean = clean.trim();
    if clean.chars().all(|c| c == '.') {
        return String::new();
    }
    truncate(clean)
}

/// At most [`MAX_NAME_CHARS`] characters; a short extension (`.pdf`) survives.
fn truncate(name: &str) -> String {
    if name.chars().count() <= MAX_NAME_CHARS {
        return name.to_owned();
    }
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && ext.chars().count() <= MAX_EXT_CHARS => {
            let keep = MAX_NAME_CHARS - ext.chars().count() - 1;
            let stem: String = stem.chars().take(keep).collect();
            format!("{stem}.{ext}")
        }
        _ => name.chars().take(MAX_NAME_CHARS).collect(),
    }
}

/// Control characters and invisible formatting (zero-width, line and
/// paragraph separators, bidi overrides, byte-order mark).
fn is_invisible(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{200B}'..='\u{200F}' | '\u{2028}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{FEFF}'
        )
}
