//! A document's `_type`: the one rule every entry path (mutations,
//! actions, the store's writer, the seed import, the import tool) applies.

use nutype::nutype;

use crate::limits::KeyColumnBounds;

/// The `_type` of a stored document: non-empty, at most
/// [`KeyColumnBounds::MAX_TYPE_BYTES`] bytes (a B-tree key column), and
/// free of U+0000 (PostgreSQL text cannot hold it). Any other string is
/// accepted as given, whitespace included: `@sanity/client` checks only
/// that `_type` is a string, and the reference stores schema type names
/// verbatim.
#[nutype(
    validate(with = validate, error = DocumentTypeError),
    derive(
        Debug,
        Clone,
        PartialEq,
        Eq,
        PartialOrd,
        Ord,
        Hash,
        AsRef,
        Borrow,
        Display,
        FromStr,
        TryFrom,
        Serialize,
        Deserialize
    )
)]
pub struct DocumentType(String);

/// Why a string is not a valid [`DocumentType`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum DocumentTypeError {
    /// `_type` is the empty string.
    #[error("_type must not be empty")]
    Empty,
    /// `_type` is longer than [`KeyColumnBounds::MAX_TYPE_BYTES`].
    #[error("_type is longer than {limit} bytes")]
    TooLong {
        /// The limit, in bytes.
        limit: usize,
    },
    /// `_type` contains U+0000.
    #[error("_type must not contain U+0000")]
    Nul,
}

impl DocumentType {
    /// Checks `text` against the rule without allocating (the planner
    /// checks every written body; the newtype is built where it is kept).
    /// O(len).
    pub fn check(text: &str) -> Result<(), DocumentTypeError> {
        validate(text)
    }

    /// The type name as text.
    pub fn as_str(&self) -> &str {
        self.as_ref()
    }
}

fn validate(text: &str) -> Result<(), DocumentTypeError> {
    if text.is_empty() {
        return Err(DocumentTypeError::Empty);
    }
    let limit = KeyColumnBounds::MAX_TYPE_BYTES;
    if text.len() > limit {
        return Err(DocumentTypeError::TooLong { limit });
    }
    if text.as_bytes().contains(&0) {
        return Err(DocumentTypeError::Nul);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_any_nonempty_bounded_nul_free_text() {
        let longest = "t".repeat(KeyColumnBounds::MAX_TYPE_BYTES);
        for text in [
            "post",
            " ",
            " post ",
            "sanity.imageAsset",
            "ü",
            longest.as_str(),
        ] {
            assert_eq!(DocumentType::check(text), Ok(()), "{text:?}");
            assert_eq!(
                text.parse::<DocumentType>().map(|t| t.to_string()),
                Ok(text.to_owned())
            );
        }
    }

    #[test]
    fn refuses_empty_overlong_and_nul() {
        let limit = KeyColumnBounds::MAX_TYPE_BYTES;
        let overlong = "t".repeat(limit + 1);
        for (text, error) in [
            ("", DocumentTypeError::Empty),
            (overlong.as_str(), DocumentTypeError::TooLong { limit }),
            ("a\0b", DocumentTypeError::Nul),
            ("\0", DocumentTypeError::Nul),
        ] {
            assert_eq!(DocumentType::check(text), Err(error), "{text:?}");
            assert_eq!(text.parse::<DocumentType>(), Err(error), "{text:?}");
        }
    }

    #[test]
    fn length_counts_bytes_not_characters() {
        let limit = KeyColumnBounds::MAX_TYPE_BYTES;
        let multibyte = "ü".repeat(limit / 2 + 1);
        assert_eq!(
            DocumentType::check(&multibyte),
            Err(DocumentTypeError::TooLong { limit })
        );
    }
}
