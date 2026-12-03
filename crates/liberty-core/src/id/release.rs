//! The release id: the `<releaseId>` of `versions.<releaseId>.<id>`.

use nutype::nutype;

use crate::id::document_id::{DocumentId, DocumentIdError, MAX_LEN as MAX_DOCUMENT_ID_LEN};
use crate::id::segment_char::is_segment_char;

/// The prefix of a release's system document id: `_.releases.<releaseId>`.
pub const RELEASE_DOCUMENT_PREFIX: &str = "_.releases.";

/// Names that mean a perspective, so no release may take them.
const RESERVED: [&str; 2] = ["drafts", "published"];

/// The id of a content release: one id segment (`A-Z a-z 0-9 _ -`, no dot),
/// never `drafts` or `published`.
#[nutype(
    validate(with = validate, error = ReleaseIdError),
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
pub struct ReleaseId(String);

/// Why a string is not a valid [`ReleaseId`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ReleaseIdError {
    /// The id is the empty string.
    #[error("release id must not be empty")]
    Empty,
    /// The id is `drafts` or `published`.
    #[error("release id must not be {0:?}")]
    Reserved(String),
    /// The id contains something other than letters, digits, `_` and `-`.
    #[error("release id may only contain letters, digits, `_` and `-`, found {0:?}")]
    InvalidCharacter(char),
}

fn validate(id: &str) -> Result<(), ReleaseIdError> {
    if id.is_empty() {
        return Err(ReleaseIdError::Empty);
    }
    if RESERVED.contains(&id) {
        return Err(ReleaseIdError::Reserved(id.to_owned()));
    }
    match id.chars().find(|c| !is_segment_char(*c)) {
        Some(bad) => Err(ReleaseIdError::InvalidCharacter(bad)),
        None => Ok(()),
    }
}

impl ReleaseId {
    /// The id as text.
    pub fn as_str(&self) -> &str {
        self.as_ref()
    }

    /// The text of the release's system document id, `_.releases.<id>`,
    /// for lookups and labels. It may exceed the id length limit (a release
    /// id has none); [`Self::document_id`] checks it.
    pub fn document_id_text(&self) -> String {
        format!("{RELEASE_DOCUMENT_PREFIX}{self}")
    }

    /// The release's system document id, `_.releases.<id>`, or
    /// [`DocumentIdError::TooLong`] when it exceeds 128 characters. A
    /// release id is one id segment, so length is the only rule it can
    /// break. O(len).
    pub fn document_id(&self) -> Result<DocumentId, DocumentIdError> {
        if RELEASE_DOCUMENT_PREFIX.len() + self.as_str().len() > MAX_DOCUMENT_ID_LEN {
            return Err(DocumentIdError::TooLong);
        }
        Ok(DocumentId::from_valid_base(self.document_id_text()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Result<ReleaseId, ReleaseIdError> {
        text.parse()
    }

    #[test]
    fn accepts_segment_ids() {
        for id in ["rABC123", "summer-drop", "a_b", "Drafts"] {
            assert_eq!(parse(id).map(|r| r.to_string()), Ok(id.to_owned()));
        }
    }

    #[test]
    fn document_id_matches_parsing_the_formatted_id() {
        for len in [1, 117, 118] {
            let release = parse(&"r".repeat(len)).unwrap();
            let text = release.document_id_text();
            assert_eq!(text, format!("_.releases.{release}"));
            assert_eq!(release.document_id(), text.parse::<DocumentId>());
        }
    }

    #[test]
    fn rejects_empty() {
        assert_eq!(parse(""), Err(ReleaseIdError::Empty));
    }

    #[test]
    fn rejects_reserved_names() {
        assert_eq!(
            parse("drafts"),
            Err(ReleaseIdError::Reserved("drafts".into()))
        );
        assert_eq!(
            parse("published"),
            Err(ReleaseIdError::Reserved("published".into()))
        );
    }

    #[test]
    fn rejects_dots_and_other_characters() {
        assert_eq!(parse("a.b"), Err(ReleaseIdError::InvalidCharacter('.')));
        assert_eq!(parse("a,b"), Err(ReleaseIdError::InvalidCharacter(',')));
    }
}
