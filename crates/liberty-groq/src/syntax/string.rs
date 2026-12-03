//! String literal scanning and escape decoding (GROQ spec §4 "String").

use std::borrow::Cow;
use std::num::ParseIntError;
use std::ops::Range;

use super::error::ErrorKind;

/// Appends `text` as a GROQ string literal to `out`: the JSON string
/// literal `liberty_value` writes, which [`scan`] reads back as `text`.
/// O(length).
pub fn write_string_literal(out: &mut String, text: &str) {
    liberty_value::write_json_string(out, text);
}

/// Why a string literal could not be scanned.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum ScanError {
    /// The closing quote is missing; the error covers the whole literal.
    Unterminated,
    /// A bad escape sequence at a byte range of the scanned text.
    Escape(ErrorKind, Range<usize>),
}

/// Scans the body of a string literal that starts right after its opening
/// `quote` (`"` or `'`).
///
/// `rest` is the source after the opening quote; error ranges are relative
/// to it. Returns the decoded value (borrowed when there are no escapes) and
/// the number of bytes consumed including the closing quote.
pub(super) fn scan(rest: &str, quote: u8) -> Result<(Cow<'_, str>, usize), ScanError> {
    let bytes = rest.as_bytes();
    let mut decoded: Option<String> = None;
    let mut run_start = 0;
    let mut i = 0;
    // Quotes and backslashes are ASCII, so they never occur inside a multi-byte
    // UTF-8 sequence and byte-wise scanning stays on char boundaries.
    while let Some(&byte) = bytes.get(i) {
        if byte == quote {
            let value = match decoded {
                None => Cow::Borrowed(&rest[..i]),
                Some(mut buf) => {
                    buf.push_str(&rest[run_start..i]);
                    Cow::Owned(buf)
                }
            };
            return Ok((value, i + 1));
        }
        if byte == b'\\' {
            let buf = decoded.get_or_insert_with(String::new);
            buf.push_str(&rest[run_start..i]);
            i = escape(rest, i, buf)?;
            run_start = i;
        } else {
            i += 1;
        }
    }
    Err(ScanError::Unterminated)
}

/// Decodes the escape sequence whose backslash is at `at` into `buf` and
/// returns the offset just past it.
fn escape(rest: &str, at: usize, buf: &mut String) -> Result<usize, ScanError> {
    let bytes = rest.as_bytes();
    let simple = match bytes.get(at + 1) {
        None => return Err(ScanError::Unterminated),
        Some(b'u') => return unicode(rest, at, buf),
        Some(b'\'') => '\'',
        Some(b'"') => '"',
        Some(b'\\') => '\\',
        Some(b'/') => '/',
        Some(b'b') => '\u{8}',
        Some(b'f') => '\u{c}',
        Some(b'n') => '\n',
        Some(b'r') => '\r',
        Some(b't') => '\t',
        Some(_) => {
            let ch = rest[at + 1..].chars().next().unwrap_or('\\');
            let end = at + 1 + ch.len_utf8();
            return Err(ScanError::Escape(ErrorKind::InvalidEscape(ch), at..end));
        }
    };
    buf.push(simple);
    Ok(at + 2)
}

/// Decodes a `\u` escape (`\uXXXX` or `\u{X..}`) into `buf`. Each escape is
/// one UTF-16 code unit, as in groq-js; a high surrogate followed by a `\u`
/// escape of a low surrogate joins with it into one character, as the two
/// JavaScript code units would.
///
/// A lone surrogate is rejected: groq-js can produce one, but a Rust `String`
/// cannot hold it.
fn unicode(rest: &str, at: usize, buf: &mut String) -> Result<usize, ScanError> {
    let (unit, end) = code_unit(rest, at)?;
    let mut code = u32::from(unit);
    let mut end = end;
    if (0xD800..0xDC00).contains(&unit) && rest.as_bytes().get(end..end + 2) == Some(b"\\u") {
        let (low, after) = code_unit(rest, end)?;
        if (0xDC00..0xE000).contains(&low) {
            code = 0x10000 + ((code - 0xD800) << 10) + (u32::from(low) - 0xDC00);
            end = after;
        }
    }
    let ch = char::from_u32(code).ok_or(ScanError::Escape(
        ErrorKind::InvalidCodePoint(code),
        at..end,
    ))?;
    buf.push(ch);
    Ok(end)
}

/// The UTF-16 code unit of the `\u` escape whose backslash is at `at`, and
/// the offset just past it.
fn code_unit(rest: &str, at: usize) -> Result<(u16, usize), ScanError> {
    let digits_at = at + 2;
    if rest.as_bytes().get(digits_at) == Some(&b'{') {
        return braced(rest, at);
    }
    let unit = hex4(rest, digits_at).ok_or_else(|| malformed(rest, at, digits_at))?;
    Ok((unit, digits_at + 4))
}

/// Decodes the `{X..}` part of `\u{X..}`; returns the code unit and the end
/// offset.
fn braced(rest: &str, at: usize) -> Result<(u16, usize), ScanError> {
    let open = at + 2;
    let digits = rest[open + 1..]
        .bytes()
        .take_while(u8::is_ascii_hexdigit)
        .count();
    let close = open + 1 + digits;
    if digits == 0 || rest.as_bytes().get(close) != Some(&b'}') {
        return Err(malformed(rest, at, close));
    }
    match js_code_unit(&rest[open + 1..close]) {
        Ok(unit) => Ok((unit, close + 1)),
        // The digits are checked hex and at most 17 are parsed, so no error
        // can occur; one would still be reported, never dropped.
        Err(_) => Err(malformed(rest, at, close)),
    }
}

/// `String.fromCharCode(parseInt(digits, 16))`, which is how groq-js decodes
/// `\u{…}`: `parseInt` rounds the exact value to the nearest `f64` (ties to
/// even; `Infinity` past `f64::MAX`), and `fromCharCode` keeps that integer
/// modulo 2^16 (`ToUint16`). So `\u{1F600}` is U+F600, not 😀.
fn js_code_unit(digits: &str) -> Result<u16, ParseIntError> {
    let significant = digits.trim_start_matches('0');
    // 18 or more significant digits is a value of at least 2^68: its `f64`
    // is a multiple of 2^16 (or `Infinity`, which `ToUint16` maps to 0), so
    // its low 16 bits are zero.
    if significant.is_empty() || significant.len() > 17 {
        return Ok(0);
    }
    let exact = u128::from_str_radix(significant, 16)?;
    #[expect(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "rounding to f64 is JavaScript's parseInt; the value stays below 2^69, so the cast back to u128 is exact and `% 2^16` fits a u16"
    )]
    let unit = ((exact as f64) as u128 % 0x1_0000) as u16;
    Ok(unit)
}

/// Exactly four hex digits at `at`.
fn hex4(rest: &str, at: usize) -> Option<u16> {
    let digits = rest.get(at..at + 4)?;
    if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u16::from_str_radix(digits, 16).ok()
}

/// A malformed `\u` escape spanning from the backslash to `upto` (clamped to
/// the next char boundary).
fn malformed(rest: &str, at: usize, upto: usize) -> ScanError {
    let mut end = upto.min(rest.len()).max(at + 2);
    while !rest.is_char_boundary(end) {
        end += 1;
    }
    ScanError::Escape(ErrorKind::MalformedUnicodeEscape, at..end)
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;

    use super::{ScanError, scan, write_string_literal};

    proptest::proptest! {
        /// Every written literal scans back to its text.
        #[test]
        fn written_literals_scan_back(text in "\\PC*|[\\x00-\\x20\"\\\\\u{7f}\u{2028}é🚀]{0,16}") {
            let mut out = String::new();
            write_string_literal(&mut out, &text);
            let (value, used) = scan(&out[1..], b'"')
                .unwrap_or_else(|e| panic!("{out:?}: {e:?}"));
            proptest::prop_assert_eq!(value.as_ref(), text.as_str());
            proptest::prop_assert_eq!(used, out.len() - 1);
        }
    }

    #[test]
    fn written_literals_escape_quotes_backslashes_and_controls() {
        let mut out = String::new();
        write_string_literal(&mut out, "a\"b\\\n\u{0}\u{1f}é");
        assert_eq!(out, r#""a\"b\\\n\u0000\u001fé""#);
    }
    use crate::syntax::error::ErrorKind;

    fn ok(body: &str) -> (Cow<'_, str>, usize) {
        scan(body, b'"').unwrap_or_else(|e| panic!("{body:?}: {e:?}"))
    }

    #[test]
    fn borrows_without_escapes() {
        let (value, len) = ok("héllo\" rest");
        assert!(matches!(value, Cow::Borrowed("héllo")));
        assert_eq!(len, "héllo\"".len());
    }

    #[test]
    fn decodes_simple_escapes() {
        assert_eq!(
            ok(r#"a\"b\\c\/d\b\f\n\r\t'""#).0,
            "a\"b\\c/d\u{8}\u{c}\n\r\t'"
        );
        assert_eq!(scan(r"\''", b'\'').map(|r| r.0), Ok(Cow::Borrowed("'")));
    }

    #[test]
    fn decodes_unicode_escapes() {
        assert_eq!(ok(r#"é""#).0, "é");
        assert_eq!(ok(r#"😀""#).0, "😀");
        assert_eq!(ok(r#"\uD83D\uDE00""#).0, "😀");
        assert_eq!(ok(r#"xAy""#).0, "xAy");
    }

    /// Each row is groq-js 2.0.4 (`expandHex`: `String.fromCharCode(
    /// parseInt(hex, 16))`), as printed by node for the same digits.
    #[test]
    fn braced_escapes_match_groq_js() {
        let rows: &[(&str, &str)] = &[
            ("1F600", "\u{F600}"),
            ("FFFFFFFFFF", "\u{FFFF}"),
            ("110000", "\0"),
            ("00000000041", "A"),
            ("12345", "\u{2345}"),
            // Below 2^53: exact, then modulo 2^16.
            ("1FFFFFFFFFFFF", "\u{FFFF}"),
            // Above 2^53: rounded to the nearest f64 first, ties to even.
            ("1FFFFFFFFFFFFFF", "\0"),
            ("100000000001234", "\u{1230}"),
            ("100000000001238", "\u{1240}"),
            ("100000000001228", "\u{1220}"),
            ("FFFFFFFFFFFFFFFFF", "\0"),
        ];
        for (hex, expected) in rows {
            let body = format!("\\u{{{hex}}}\"");
            assert_eq!(ok(&body).0, *expected, "\\u{{{hex}}}");
        }
        // `parseInt` gives `Infinity`, which `fromCharCode` maps to 0.
        let huge = format!("\\u{{1{}}}\"", "0".repeat(300));
        assert_eq!(ok(&huge).0, "\0");
        // Code units join into a pair across both escape forms.
        assert_eq!(ok(r#"\u{D83D}\u{DE00}""#).0, "😀");
        assert_eq!(ok(r#"\uD83D\u{DE00}""#).0, "😀");
        assert_eq!(ok(r#"\u{1D83D}\uDE00""#).0, "😀");
    }

    #[test]
    fn rejects_bad_escapes_with_spans() {
        let err = |body: &str| scan(body, b'"').err();
        assert_eq!(
            err(r#"ab\q""#),
            Some(ScanError::Escape(ErrorKind::InvalidEscape('q'), 2..4))
        );
        assert_eq!(
            err(r#"\uD83D""#),
            Some(ScanError::Escape(ErrorKind::InvalidCodePoint(0xD83D), 0..6))
        );
        // A lone surrogate, also when the low 16 bits of a braced escape
        // make one: groq-js keeps it, a Rust `String` cannot.
        assert_eq!(
            err(r#"\u{1D83D}x""#),
            Some(ScanError::Escape(ErrorKind::InvalidCodePoint(0xD83D), 0..9))
        );
        assert_eq!(
            err(r#"\uDE00""#),
            Some(ScanError::Escape(ErrorKind::InvalidCodePoint(0xDE00), 0..6))
        );
        assert_eq!(
            err(r#"\u12""#),
            Some(ScanError::Escape(ErrorKind::MalformedUnicodeEscape, 0..2))
        );
        assert_eq!(
            err(r#"\u{}""#),
            Some(ScanError::Escape(ErrorKind::MalformedUnicodeEscape, 0..3))
        );
        assert_eq!(err(r#"\ué""#).map(|_| ()), Some(()));
        assert_eq!(err(r"abc\"), Some(ScanError::Unterminated));
        assert_eq!(err("abc"), Some(ScanError::Unterminated));
    }
}
