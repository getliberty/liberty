//! `Range` requests against a blob's length (RFC 9110 §14).
//!
//! `headers::Range` carries the header, but its `satisfiable_ranges`
//! answers "unsatisfiable" for a suffix longer than the representation (RFC:
//! the whole representation) and silently drops malformed specs (RFC: ignore
//! the header), so the specs are evaluated here. One pass, O(header bytes),
//! no allocation: a thousand `0-0,` specs cost one scan and answer 200.

use std::num::IntErrorKind;

use super::headers::raw_value;
use crate::blob::ByteRange;

/// What a `Range` header means for a representation of a given length.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RangeDecision {
    /// Serve everything with 200: the header is malformed, or asks for more
    /// than one range (no `multipart/byteranges`, so no amplification),
    /// and at least one of them could be served.
    Full,
    /// Serve these bytes with 206.
    Partial(ByteRange),
    /// 416: no spec starts inside the representation.
    Unsatisfiable,
}

/// One syntactically valid spec, resolved against the length.
enum Spec {
    Satisfiable(ByteRange),
    /// A suffix of an empty body: the whole (empty) representation, 200.
    Whole,
    Unsatisfiable,
}

/// Decides what `range` means for `len` bytes.
pub(super) fn decide(range: &headers::Range, len: u64) -> RangeDecision {
    let value = raw_value(range);
    let Some(text) = value.as_ref().and_then(|value| value.to_str().ok()) else {
        // A value that is not visible ASCII is a malformed header, which
        // RFC 9110 says to ignore.
        return RangeDecision::Full;
    };
    let Some(specs) = text.strip_prefix("bytes=") else {
        return RangeDecision::Full;
    };

    let mut found = None;
    let mut satisfiable = 0_u32;
    let mut total = 0_u32;
    for spec in specs.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        total += 1;
        match resolve(spec, len) {
            Err(Malformed) => return RangeDecision::Full,
            Ok(Spec::Unsatisfiable) => {}
            Ok(Spec::Whole) => satisfiable += 1,
            Ok(Spec::Satisfiable(bytes)) => {
                satisfiable += 1;
                found = Some(bytes);
            }
        }
    }
    // One spec is a 206; several are a 200 (unless none could be served),
    // because we never build a `multipart/byteranges` body.
    match (total, satisfiable, found) {
        (0, ..) => RangeDecision::Full,
        (_, 0, _) => RangeDecision::Unsatisfiable,
        (1, 1, Some(bytes)) => RangeDecision::Partial(bytes),
        _ => RangeDecision::Full,
    }
}

/// A spec that is not `first-last`, `first-` or `-suffix` (RFC 9110 §14.1.2).
struct Malformed;

fn resolve(spec: &str, len: u64) -> Result<Spec, Malformed> {
    let (first, last) = spec.split_once('-').ok_or(Malformed)?;
    let first = position(first)?;
    let last = position(last)?;
    Ok(match (first, last) {
        (None, None) => return Err(Malformed),
        // `-<n>`: the last n bytes (all of them when n exceeds the length).
        (None, Some(0)) => Spec::Unsatisfiable,
        (None, Some(_)) if len == 0 => Spec::Whole,
        (None, Some(n)) => satisfiable(len.saturating_sub(n), len),
        // A reversed range is malformed wherever it lies.
        (Some(start), Some(end)) if end < start => return Err(Malformed),
        (Some(start), _) if start >= len => Spec::Unsatisfiable,
        (Some(start), None) => satisfiable(start, len),
        (Some(start), Some(end)) => satisfiable(start, end.saturating_add(1).min(len)),
    })
}

/// `start..end` as a range; the arms above only build non-empty ones
/// (`start < len`, `end > start`), and an empty one could not be served.
fn satisfiable(start: u64, end: u64) -> Spec {
    ByteRange::new(start, end).map_or(Spec::Unsatisfiable, Spec::Satisfiable)
}

/// `Ok(None)`: absent. Digit strings beyond `u64` lie past any length, so
/// they saturate.
fn position(text: &str) -> Result<Option<u64>, Malformed> {
    if text.is_empty() {
        return Ok(None);
    }
    if !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(Malformed);
    }
    match text.parse::<u64>() {
        Ok(n) => Ok(Some(n)),
        // Digits only, so overflow is the one way to fail.
        Err(error) if *error.kind() == IntErrorKind::PosOverflow => Ok(Some(u64::MAX)),
        Err(_) => Err(Malformed),
    }
}
