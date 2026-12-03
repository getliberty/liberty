//! The characters of one id segment (`A-Z a-z 0-9 _ -`): release ids,
//! dataset names after their first character, and the management plane's
//! opaque ids. One predicate, and its JSON Schema character class.

/// `is_segment_char` as a regular-expression character class.
#[cfg_attr(
    not(feature = "schemars"),
    expect(dead_code, reason = "read by the JSON Schemas only")
)]
pub(crate) const SEGMENT_CLASS: &str = "A-Za-z0-9_-";

/// Whether `c` may appear in an id segment.
pub(crate) fn is_segment_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-')
}
