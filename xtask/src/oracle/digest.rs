//! [`Normalizer::digest_long_strings`]: a kept archive's padding written as
//! its digest, the one rewrite of a kept archive beyond its secrets.

use std::fmt::Write as _;

use anyhow::Context as _;
use sha2::{Digest as _, Sha256};

use super::normalize::Normalizer;

/// A kept archive's strings longer than this, in bytes, are written as
/// their digest ([`Normalizer::digest_long_strings`]): a 64 KiB string is
/// far above any field a document's shape needs, so only padding is.
pub(crate) const DIGEST_ABOVE_BYTES: usize = 64 * 1024;

impl Normalizer {
    /// JSON `text` (a kept archive's NDJSON) with every string longer than
    /// [`DIGEST_ABOVE_BYTES`] written as `"<sha256:<hex> bytes:<n>>"` of its
    /// decoded UTF-8, in place; every other byte as it was. The one rewrite
    /// of a kept archive beyond its secrets: the digest still shows whether
    /// the string survived byte for byte, without a second copy of it.
    /// O(text).
    pub(crate) fn digest_long_strings(text: &str) -> anyhow::Result<String> {
        let bytes = text.as_bytes();
        let mut out = String::with_capacity(text.len());
        let (mut copied, mut at) = (0, 0);
        while let Some(offset) = bytes[at..].iter().position(|&byte| byte == b'"') {
            let start = at + offset;
            let end = string_end(bytes, start)
                .with_context(|| format!("an unterminated JSON string at byte {start}"))?;
            // A literal is never shorter than the string it encodes.
            if end - start > DIGEST_ABOVE_BYTES {
                let value: String = serde_json::from_str(&text[start..=end])
                    .with_context(|| format!("the JSON string at byte {start}"))?;
                if value.len() > DIGEST_ABOVE_BYTES {
                    let digest = hex::encode(Sha256::digest(value.as_bytes()));
                    out.push_str(&text[copied..start]);
                    write!(out, "\"<sha256:{digest} bytes:{}>\"", value.len())?;
                    copied = end + 1;
                }
            }
            at = end + 1;
        }
        out.push_str(&text[copied..]);
        Ok(out)
    }
}

/// The index of the `"` that closes the JSON string opening at `start`.
fn string_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut at = start + 1;
    while let Some(&byte) = bytes.get(at) {
        match byte {
            b'\\' => at += 2,
            b'"' => return Some(at),
            _ => at += 1,
        }
    }
    None
}
