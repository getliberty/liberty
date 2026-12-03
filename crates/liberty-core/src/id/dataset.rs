//! The dataset name: the `{dataset}` path segment of every data endpoint.

use nutype::nutype;

use crate::id::segment_char::is_segment_char;

/// The longest name, not counting a leading `~`.
pub(crate) const MAX_LEN: usize = 64;

/// The characters a name may start with (after the optional `~`).
#[cfg_attr(
    not(feature = "schemars"),
    expect(dead_code, reason = "read by the JSON Schemas only")
)]
pub(crate) const START_CLASS: &str = "a-z0-9";

/// A dataset name, validated exactly as `@sanity/client` does
/// (`^~?[a-z0-9][-\w]{0,63}$`): an optional leading `~`, then a lowercase
/// letter or digit, then up to 63 of `A-Z a-z 0-9 _ -`.
#[nutype(
    validate(with = validate, error = DatasetNameError),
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
pub struct DatasetName(String);

/// Why a string is not a valid [`DatasetName`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DatasetNameError {
    /// Nothing (or only `~`) was given.
    #[error("dataset name must not be empty")]
    Empty,
    /// More than 64 characters after the optional `~`.
    #[error("dataset name must be at most {MAX_LEN} characters")]
    TooLong,
    /// The first character (after `~`) is not `a-z` or `0-9`.
    #[error("dataset name must start with a-z or 0-9, found {0:?}")]
    InvalidStart(char),
    /// A later character is not a letter, digit, `_` or `-`.
    #[error("dataset name may only contain letters, digits, `_` and `-`, found {0:?}")]
    InvalidCharacter(char),
}

fn validate(name: &str) -> Result<(), DatasetNameError> {
    let name = name.strip_prefix('~').unwrap_or(name);
    let mut chars = name.chars();
    let first = chars.next().ok_or(DatasetNameError::Empty)?;
    if !matches!(first, 'a'..='z' | '0'..='9') {
        return Err(DatasetNameError::InvalidStart(first));
    }
    if let Some(bad) = chars.find(|c| !is_segment_char(*c)) {
        return Err(DatasetNameError::InvalidCharacter(bad));
    }
    if name.len() > MAX_LEN {
        return Err(DatasetNameError::TooLong);
    }
    Ok(())
}

impl DatasetName {
    /// The name as text.
    pub fn as_str(&self) -> &str {
        self.as_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Result<DatasetName, DatasetNameError> {
        text.parse()
    }

    #[test]
    fn accepts_client_valid_names() {
        for name in ["production", "e2e", "0a", "a-B_c", "~private", "a"] {
            assert_eq!(parse(name).map(|n| n.to_string()), Ok(name.to_owned()));
        }
        assert!(parse(&"a".repeat(64)).is_ok());
        assert!(parse(&format!("~{}", "a".repeat(64))).is_ok());
    }

    #[test]
    fn rejects_empty() {
        assert_eq!(parse(""), Err(DatasetNameError::Empty));
        assert_eq!(parse("~"), Err(DatasetNameError::Empty));
    }

    #[test]
    fn rejects_too_long() {
        assert_eq!(parse(&"a".repeat(65)), Err(DatasetNameError::TooLong));
    }

    #[test]
    fn rejects_bad_start() {
        assert_eq!(parse("Prod"), Err(DatasetNameError::InvalidStart('P')));
        assert_eq!(parse("_a"), Err(DatasetNameError::InvalidStart('_')));
        assert_eq!(parse("~~a"), Err(DatasetNameError::InvalidStart('~')));
    }

    #[test]
    fn rejects_bad_characters() {
        assert_eq!(parse("a.b"), Err(DatasetNameError::InvalidCharacter('.')));
        assert_eq!(parse("a b"), Err(DatasetNameError::InvalidCharacter(' ')));
        assert_eq!(parse("aé"), Err(DatasetNameError::InvalidCharacter('é')));
    }
}
