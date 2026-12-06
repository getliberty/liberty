//! One id a `/data/doc` request asks for. Ids are "not validated beyond
//! UTF-8" (D:doc), so a request may name text outside the document id
//! syntax (`a,b`, `-x`, `a..b`, the empty part of `a,,b`). No stored
//! document has such an id, but its omission still follows the caller's
//! read access like every other id: `permission` when the caller may not
//! read it, else `existence`.

use std::borrow::Cow;

use liberty_core::{DocumentId, DocumentIdError};

/// A requested id.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum RequestedId {
    /// A valid document id: looked up.
    Document(DocumentId),
    /// Any other text: no stored document can have it, so it is never
    /// looked up.
    Unnamable(String),
}

impl RequestedId {
    /// `text` as a document id when it is one, else [`Self::Unnamable`].
    /// O(length).
    pub fn parse(text: &str) -> Self {
        match text.parse::<DocumentId>() {
            Ok(id) => Self::Document(id),
            Err(error) => {
                names_no_document(&error);
                Self::Unnamable(text.to_owned())
            }
        }
    }

    /// The id as requested.
    pub fn text(&self) -> Cow<'_, str> {
        match self {
            Self::Document(id) => Cow::Owned(id.to_string()),
            Self::Unnamable(text) => Cow::Borrowed(text),
        }
    }
}

impl From<DocumentId> for RequestedId {
    fn from(id: DocumentId) -> Self {
        Self::Document(id)
    }
}

/// Exhaustiveness guard, deliberately empty: every way text can miss the
/// document id syntax means no stored document has it (the store only
/// writes valid ids), so the lookup's answer is "absent", not an error.
/// Matched per variant so that a new kind of [`DocumentIdError`] fails to
/// compile here until someone decides whether it still names no document.
fn names_no_document(error: &DocumentIdError) {
    match error {
        DocumentIdError::Empty
        | DocumentIdError::TooLong
        | DocumentIdError::InvalidStart(_)
        | DocumentIdError::InvalidCharacter(_)
        | DocumentIdError::EmptySegment
        | DocumentIdError::MissingBase
        | DocumentIdError::InvalidRelease(_) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_ids_are_documents_and_others_unnamable() {
        assert!(matches!(
            RequestedId::parse("drafts.a"),
            RequestedId::Document(_)
        ));
        for text in ["a,b", "-x", "a..b", "", "é "] {
            assert_eq!(
                RequestedId::parse(text),
                RequestedId::Unnamable(text.to_owned()),
                "{text:?}"
            );
        }
        assert_eq!(RequestedId::parse("a,b").text(), "a,b");
        assert_eq!(RequestedId::parse("drafts.a").text(), "drafts.a");
    }
}
