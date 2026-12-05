//! JavaScript's `decodeURI`, which diff-match-patch uses for patch lines.
//!
//! Ported from `@sanity/diff-match-patch` 3.2.1 (Apache-2.0), modified;
//! see `THIRD-PARTY-NOTICES`.

use crate::error::DmpError;

/// Characters `decodeURI` leaves percent-encoded.
const RESERVED: &str = ";/?:@&=+$,#";

/// Decodes `%XX` UTF-8 escapes, keeping escapes of reserved characters
/// as written. Fails on malformed escapes or invalid UTF-8, as
/// `decodeURI` does.
pub(crate) fn decode_uri(input: &str) -> Result<String, DmpError> {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'%' {
            let rest = &input[i..];
            let Some(c) = rest.chars().next() else { break };
            out.push(c);
            i += c.len_utf8();
            continue;
        }
        let lead = hex_byte(input, i)?;
        if lead < 0x80 {
            let c = char::from(lead);
            if RESERVED.contains(c) {
                out.push_str(&input[i..i + 3]);
            } else {
                out.push(c);
            }
            i += 3;
            continue;
        }
        let width = match lead {
            0xC0..=0xDF => 2,
            0xE0..=0xEF => 3,
            0xF0..=0xF7 => 4,
            _ => return Err(malformed(input)),
        };
        let mut encoded = vec![lead];
        for k in 1..width {
            let at = i + 3 * k;
            if bytes.get(at) != Some(&b'%') {
                return Err(malformed(input));
            }
            let continuation = hex_byte(input, at)?;
            if continuation & 0xC0 != 0x80 {
                return Err(malformed(input));
            }
            encoded.push(continuation);
        }
        // `from_utf8` rejects overlong forms, surrogates and values past
        // U+10FFFF, like decodeURI.
        let decoded = std::str::from_utf8(&encoded).map_err(|source| DmpError::Utf8 {
            text: input.to_owned(),
            source,
        })?;
        out.push_str(decoded);
        i += 3 * width;
    }
    Ok(out)
}

/// The byte of the `%XX` escape at `at`.
fn hex_byte(input: &str, at: usize) -> Result<u8, DmpError> {
    let bytes = input.as_bytes();
    let digit = |offset: usize| bytes.get(at + offset).copied().and_then(hex_digit);
    match (digit(1), digit(2)) {
        (Some(high), Some(low)) => Ok(high << 4 | low),
        _ => Err(malformed(input)),
    }
}

/// The value of one ASCII hex digit.
fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn malformed(input: &str) -> DmpError {
    DmpError::Escape {
        text: input.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_like_javascript() {
        assert_eq!(decode_uri("a%20b").as_deref(), Ok("a b"));
        assert_eq!(decode_uri("%F0%9F%98%80").as_deref(), Ok("\u{1F600}"));
        assert_eq!(decode_uri("%3B%2f").as_deref(), Ok("%3B%2f"));
        assert_eq!(decode_uri("100%25").as_deref(), Ok("100%"));
        assert!(decode_uri("%").is_err());
        assert!(decode_uri("%zz").is_err());
        assert!(decode_uri("%ED%A0%80").is_err());
        assert!(decode_uri("%C0%80").is_err());
    }
}
