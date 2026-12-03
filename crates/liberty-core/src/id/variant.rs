//! The content variant id: the `<variantId>` of `_.variants.<variantId>`
//! (`vendor/sanity/packages/sanity/src/core/variants/ACTIONS.md`).

use nutype::nutype;

use crate::id::document_id::DocumentId;
use crate::id::segment_char::is_segment_char;

/// The prefix of a variant definition's system document id:
/// `_.variants.<variantId>`.
pub const VARIANT_DOCUMENT_PREFIX: &str = "_.variants.";

/// Maximum length of a variant id so that `_.variants.<variantId>` fits within
/// [`super::document_id::MAX_LEN`] (128 bytes).
const MAX_LEN: usize = super::document_id::MAX_LEN - VARIANT_DOCUMENT_PREFIX.len();

/// The short id of a content variant definition: one non-empty path
/// segment (`A-Z a-z 0-9 _ -`, no dot), at most 117 bytes so
/// `_.variants.<variantId>` stays within the 128-byte document id cap.
#[nutype(
    validate(with = validate, error = VariantIdError),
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
pub struct VariantId(String);

/// Why a string is not a valid [`VariantId`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum VariantIdError {
    /// The id is the empty string.
    #[error("variant id must not be empty")]
    Empty,
    /// The id exceeds [`MAX_LEN`] characters (117 bytes).
    #[error("variant id must be at most {MAX_LEN} characters")]
    TooLong,
    /// The id contains something other than letters, digits, `_` and `-`.
    #[error("variant id may only contain letters, digits, `_` and `-`, found {0:?}")]
    InvalidCharacter(char),
}

fn validate(id: &str) -> Result<(), VariantIdError> {
    if id.is_empty() {
        return Err(VariantIdError::Empty);
    }
    if id.len() > MAX_LEN {
        return Err(VariantIdError::TooLong);
    }
    match id.chars().find(|c| !is_segment_char(*c)) {
        Some(bad) => Err(VariantIdError::InvalidCharacter(bad)),
        None => Ok(()),
    }
}

impl VariantId {
    /// The id as text.
    pub fn as_str(&self) -> &str {
        self.as_ref()
    }

    /// The definition's system document id, `_.variants.<id>`. Infallible:
    /// [`MAX_LEN`] keeps it within the document id length limit, and a
    /// variant id is one id segment. O(len).
    pub fn document_id(&self) -> DocumentId {
        DocumentId::from_valid_base(format!("{VARIANT_DOCUMENT_PREFIX}{self}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Result<VariantId, VariantIdError> {
        text.parse()
    }

    #[test]
    fn accepts_single_segment_ids() {
        for id in ["Ab12cd34", "loyal-us", "tier_1", "a"] {
            assert_eq!(parse(id).map(|v| v.as_str().to_owned()), Ok(id.to_owned()));
        }
    }

    #[test]
    fn document_id_matches_parsing_the_formatted_id() {
        for len in [1, MAX_LEN] {
            let variant = parse(&"v".repeat(len)).unwrap();
            let text = format!("_.variants.{variant}");
            assert_eq!(Ok(variant.document_id()), text.parse::<DocumentId>());
        }
    }

    #[test]
    fn rejects_empty() {
        assert_eq!(parse(""), Err(VariantIdError::Empty));
    }

    #[test]
    fn enforces_max_length_for_system_variant_document_id() {
        assert_eq!(MAX_LEN, 117);
        let max_ok = "a".repeat(MAX_LEN);
        assert_eq!(parse(&max_ok).map(|v| v.as_str().len()), Ok(MAX_LEN));
        let too_long = "a".repeat(MAX_LEN + 1);
        assert_eq!(parse(&too_long), Err(VariantIdError::TooLong));
    }

    #[test]
    fn rejects_dots_and_other_characters() {
        assert_eq!(parse("a.b"), Err(VariantIdError::InvalidCharacter('.')));
        assert_eq!(parse("a/b"), Err(VariantIdError::InvalidCharacter('/')));
        assert_eq!(parse("a b"), Err(VariantIdError::InvalidCharacter(' ')));
    }
}
