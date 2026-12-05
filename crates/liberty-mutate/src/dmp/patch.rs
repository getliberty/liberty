//! Parsed diff-match-patch patches and the patch text parser.
//!
//! Ported from `@sanity/diff-match-patch` 3.2.1 (Apache-2.0), modified;
//! see `THIRD-PARTY-NOTICES`.

use std::num::IntErrorKind;

use liberty_value::MAX_SAFE_INTEGER;

use crate::dmp::diff::{Diff, Op};
use crate::dmp::text::units;
use crate::dmp::uri::decode_uri;
use crate::dmp::utf8::count_utf8_bytes;
use crate::error::DmpError;

/// One hunk of a patch. Starts are UTF-8 byte offsets after parsing and
/// UTF-16 positions after [`crate::dmp::utf8::adjust_indices_to_ucs2`];
/// lengths are in UTF-16 code units.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct DmpPatch {
    pub(crate) diffs: Vec<Diff>,
    pub(crate) start1: i64,
    pub(crate) start2: i64,
    pub(crate) length1: i64,
    pub(crate) length2: i64,
}

impl DmpPatch {
    pub(crate) fn new(start1: i64, start2: i64) -> Self {
        Self {
            diffs: Vec::new(),
            start1,
            start2,
            length1: 0,
            length2: 0,
        }
    }
}

/// `^@@ -(\d+),?(\d*) \+(\d+),?(\d*) @@$`
fn parse_header(line: &str) -> Option<(i64, &str, i64, &str)> {
    let inner = line.strip_prefix("@@ -")?.strip_suffix(" @@")?;
    let (old, new) = inner.split_once(" +")?;
    let (start1, len1) = parse_range(old)?;
    let (start2, len2) = parse_range(new)?;
    Some((start1, len1, start2, len2))
}

/// `(\d+),?(\d*)`
fn parse_range(text: &str) -> Option<(i64, &str)> {
    let digits_end = text
        .bytes()
        .position(|b| !b.is_ascii_digit())
        .unwrap_or(text.len());
    if digits_end == 0 {
        return None;
    }
    let (start, rest) = text.split_at(digits_end);
    let len = rest.strip_prefix(',').unwrap_or(rest);
    if !len.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((parse_number(start)?, len))
}

/// A header number of ASCII digits, saturating at [`MAX_SAFE_INTEGER`].
fn parse_number(digits: &str) -> Option<i64> {
    match digits.parse::<i64>() {
        Ok(number) => Some(number.min(MAX_SAFE_INTEGER)),
        Err(error) if *error.kind() == IntErrorKind::PosOverflow => Some(MAX_SAFE_INTEGER),
        Err(error) => {
            debug_assert!(false, "header digits {digits:?} failed to parse: {error}");
            None
        }
    }
}

/// Applies the header's length field: empty means 1 (and the start is
/// one-based), `0` means an empty range at the given offset.
fn header_range(start: i64, len: &str) -> Option<(i64, i64)> {
    Some(match len {
        "" => (start - 1, 1),
        "0" => (start, 0),
        digits => (start - 1, parse_number(digits)?),
    })
}

/// The empty patch a header line opens.
fn header_patch(line: &str) -> Result<DmpPatch, DmpError> {
    let invalid = || DmpError::Header {
        line: line.to_owned(),
    };
    let (start1, len1, start2, len2) = parse_header(line).ok_or_else(invalid)?;
    let (start1, length1) = header_range(start1, len1).ok_or_else(invalid)?;
    let (start2, length2) = header_range(start2, len2).ok_or_else(invalid)?;
    Ok(DmpPatch {
        diffs: Vec::new(),
        start1,
        start2,
        length1,
        length2,
    })
}

/// Adds the body line `line` (its first character `sign`: `-`, `+` or a
/// space) to `patch` as one diff.
fn push_line(patch: &mut DmpPatch, sign: char, line: &str) -> Result<(), DmpError> {
    let body = &line[sign.len_utf8()..];
    let decoded = units(&decode_uri(body)?);
    // The header counts UTF-8 bytes; the lengths are kept in UTF-16
    // code units.
    let extra = count_utf8_bytes(&decoded) - crate::dmp::text::len_i64(&decoded);
    let op = match sign {
        '-' => {
            patch.length1 -= extra;
            Op::Delete
        }
        '+' => {
            patch.length2 -= extra;
            Op::Insert
        }
        ' ' => {
            patch.length1 -= extra;
            patch.length2 -= extra;
            Op::Equal
        }
        other => {
            return Err(DmpError::Mode {
                mode: other,
                line: line.to_owned(),
            });
        }
    };
    patch.diffs.push(Diff::new(op, decoded));
    Ok(())
}

/// Parses patch text (`@@ -1,13 +1,12 @@\n The \n-rabid\n+nice\n  dog\n`).
pub(crate) fn parse(text: &str) -> Result<Vec<DmpPatch>, DmpError> {
    let mut patches = Vec::new();
    if text.is_empty() {
        return Ok(patches);
    }
    let lines: Vec<&str> = text.split('\n').collect();
    let mut pointer = 0;
    while pointer < lines.len() {
        let mut patch = header_patch(lines[pointer])?;
        pointer += 1;
        while pointer < lines.len() {
            let current = lines[pointer];
            let Some(sign) = current.chars().next() else {
                // A blank line is ignored.
                pointer += 1;
                continue;
            };
            if sign == '@' {
                break;
            }
            push_line(&mut patch, sign, current)?;
            pointer += 1;
        }
        patches.push(patch);
    }
    Ok(patches)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_hunk() {
        let patches = parse("@@ -1,13 +1,12 @@\n The \n-rabid\n+nice\n  dog\n")
            .expect("the patch text parses");
        assert_eq!(patches.len(), 1);
        let patch = &patches[0];
        assert_eq!((patch.start1, patch.start2), (0, 0));
        assert_eq!((patch.length1, patch.length2), (13, 12));
        assert_eq!(patch.diffs.len(), 4);
    }

    #[test]
    fn counts_lengths_in_utf16() {
        let patches = parse("@@ -1,4 +1,1 @@\n-%F0%9F%98%80\n+x\n").expect("the patch text parses");
        assert_eq!((patches[0].length1, patches[0].length2), (2, 1));
    }

    #[test]
    fn rejects_garbage() {
        assert!(parse("nope").is_err());
        assert!(parse("@@ -1 +1 @@\n?x").is_err());
        assert!(parse("@@ -1 +1 @@\n-%E0%A4%A").is_err());
    }
}
