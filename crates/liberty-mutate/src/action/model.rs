//! Document and version actions as typed values: what a `POST
//! /data/actions` body asks for once its ids are parsed (WP §5.3). Field
//! names follow what Studio and `@sanity/client` send.

use liberty_core::{DocumentId, Rev};

use crate::{ActionPatch, DeleteHistory, Document};

/// One action of an actions request. Ids are typed; whether they name the
/// right variant (draft, version, published) of the right document is
/// checked when the action is expanded.
#[derive(Debug, Clone)]
pub enum Action {
    /// `sanity.action.document.create`: create a draft or version.
    Create {
        /// The published id of the document.
        published: DocumentId,
        /// The draft or version to create.
        document: Document,
        /// What to do when it exists.
        if_exists: IfExists,
    },
    /// `sanity.action.document.edit`: patch a draft or version, copying it
    /// from the published document first when it is missing.
    Edit {
        /// The draft or version id (`draftId`, or `versionId` in the docs).
        target: DocumentId,
        /// The published id.
        published: DocumentId,
        /// Operations and optional revision guard for the selected draft or version.
        patch: ActionPatch,
    },
    /// `sanity.action.document.publish`.
    Publish {
        /// The draft or version to publish (`draftId` / `versionId`).
        source: DocumentId,
        /// The published id.
        published: DocumentId,
        /// `ifDraftRevisionId` / `ifVersionRevisionId`.
        if_source_revision: Option<Rev>,
        /// `ifPublishedRevisionId`.
        if_published_revision: Option<Rev>,
    },
    /// `sanity.action.document.unpublish`.
    Unpublish {
        /// The draft that receives the content when it is missing.
        draft: DocumentId,
        /// The published id.
        published: DocumentId,
    },
    /// `sanity.action.document.discard` (deprecated): delete a draft or
    /// version that must exist.
    Discard {
        /// The draft or version id.
        target: DocumentId,
        /// What happens to its history (`purge`).
        history: DeleteHistory,
        /// Optional optimistic revision precondition (internal guard for
        /// own-draft MCP discards; not accepted on Sanity's HTTP wire schema).
        if_revision: Option<Rev>,
    },
    /// `sanity.action.document.delete`.
    Delete {
        /// The published id.
        published: DocumentId,
        /// Every draft and version id of the document that exists.
        include_drafts: Vec<DocumentId>,
        /// What happens to its history (`purge`).
        history: DeleteHistory,
    },
    /// `sanity.action.document.replaceDraft` (deprecated).
    ReplaceDraft {
        /// The published id.
        published: DocumentId,
        /// The new draft, whole.
        document: Document,
    },
    /// A `sanity.action.document.version.*` action.
    Version(VersionAction),
}

/// The version actions (`sanity.action.document.version.*`). Each also
/// accepts a draft id where it names a version.
#[derive(Debug, Clone)]
pub enum VersionAction {
    /// `version.create`.
    Create(VersionCreate),
    /// `version.discard`: delete a draft or version that must exist.
    Discard {
        /// The draft or version id.
        version: DocumentId,
        /// What happens to its history (`purge`).
        history: DeleteHistory,
        /// Optional optimistic revision precondition (internal guard for
        /// own-draft MCP discards; not accepted on Sanity's HTTP wire schema).
        if_revision: Option<Rev>,
    },
    /// `version.replace`.
    Replace {
        /// The new draft or version, whole.
        document: Document,
    },
    /// `version.unpublish`.
    Unpublish {
        /// The version to mark.
        version: DocumentId,
        /// The published id.
        published: DocumentId,
    },
}

/// The two forms of `sanity.action.document.version.create`.
#[derive(Debug, Clone)]
pub enum VersionCreate {
    /// Form A: the version's content is given.
    Document {
        /// The published id.
        published: DocumentId,
        /// The draft or version to create.
        document: Document,
    },
    /// Form B: the version is copied from another document.
    Copy {
        /// The published id.
        published: DocumentId,
        /// The document to copy (`baseId`).
        base: DocumentId,
        /// The draft or version to create (`versionId`).
        version: DocumentId,
        /// `ifBaseRevisionId`.
        if_base_revision: Option<Rev>,
    },
}

/// `ifExists` of `sanity.action.document.create`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IfExists {
    /// The action fails (409).
    Fail,
    /// The action does nothing.
    Ignore,
}
