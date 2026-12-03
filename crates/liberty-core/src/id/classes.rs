//! [`DocumentClasses`]: which variants of a document, besides the
//! published one, a consumer of changes takes: a listener (drafts always,
//! release versions with `includeAllVersions`) or a webhook
//! (`includeDrafts`, `includeAllVersions`). One test of an id's class for
//! both, from its parsed [`DocumentVariant`].

use super::document_id::{DocumentId, DocumentVariant};

/// The document variants admitted besides published documents.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct DocumentClasses {
    /// `drafts.<id>`.
    pub drafts: bool,
    /// `versions.<release>.<id>`.
    pub versions: bool,
}

impl DocumentClasses {
    /// Whether document `id` is admitted. O(1).
    pub fn admits(self, id: &DocumentId) -> bool {
        match id.variant() {
            DocumentVariant::Published => true,
            DocumentVariant::Draft => self.drafts,
            DocumentVariant::Version(_) => self.versions,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::DocumentClasses;
    use crate::DocumentId;

    fn id(text: &str) -> DocumentId {
        text.parse().unwrap()
    }

    #[test]
    fn published_documents_are_always_admitted_and_variants_by_class() {
        let ids = [id("a"), id("drafts.a"), id("versions.r1.a")];
        let admitted = |classes: DocumentClasses| ids.each_ref().map(|id| classes.admits(id));
        let none = DocumentClasses::default();
        assert_eq!(admitted(none), [true, false, false]);
        let drafts = DocumentClasses {
            drafts: true,
            ..none
        };
        assert_eq!(admitted(drafts), [true, true, false]);
        let versions = DocumentClasses {
            versions: true,
            ..none
        };
        assert_eq!(admitted(versions), [true, false, true]);
    }
}
