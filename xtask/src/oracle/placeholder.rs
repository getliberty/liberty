//! The placeholder vocabulary of a fixture: a [`Secret`] has one fixed
//! placeholder (`<projectId>`), a [`Volatile`] value a numbered one per kind
//! (`<rev:1>`), learnt from the field names that carry it.

/// A value that must never reach a fixture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::IntoStaticStr)]
#[strum(serialize_all = "camelCase", prefix = "<", suffix = ">")]
pub(crate) enum Secret {
    ProjectId,
    OrgId,
    /// The scratch dataset: its name is random per run, so it is volatile too.
    Dataset,
    UserId,
    /// The id `/auth/id` answers for the token.
    SessionId,
    Token,
}

impl Secret {
    pub(super) fn placeholder(self) -> &'static str {
        self.into()
    }

    /// The name a leak error uses: the kind, never the value.
    pub(super) fn kind(self) -> &'static str {
        match self {
            Self::ProjectId => "project id",
            Self::OrgId => "organization id",
            Self::Dataset => "scratch dataset name",
            Self::UserId => "user id",
            Self::SessionId => "session id",
            Self::Token => "token",
        }
    }
}

/// A server-generated value that differs on every run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::IntoStaticStr)]
#[strum(serialize_all = "camelCase")]
pub(super) enum Volatile {
    Rev,
    Txn,
    Cursor,
    /// One of a query answer's `syncTags` (cache tags).
    SyncTag,
    /// A user other than the token's own (a group member, an author): a
    /// person's id, so never written as is.
    User,
    /// An uploaded asset's content hash, inside its `_id`, `path` and `url`
    /// too; a later step names its CDN path with it.
    Asset,
    /// An asset upload's id.
    Upload,
    /// A release action's workflow run id.
    Workflow,
    /// An uploaded asset's document id (`image-<hash>-<w>x<h>-<ext>`), learnt
    /// only from a step that binds it ([`Binding::AssetDocument`]), never
    /// from a key: later steps reference the asset by it.
    ///
    /// [`Binding::AssetDocument`]: super::probe::Binding::AssetDocument
    #[strum(serialize = "assetDoc")]
    AssetDocument,
    /// A webhook's id, learnt only from a step that binds it ([`Binding::Hook`]).
    ///
    /// [`Binding::Hook`]: super::probe::Binding::Hook
    Hook,
    /// A listen stream's server-assigned `listenerName`.
    Listener,
    /// A listen mutation event's `eventId` (`<txn>#<docId>@<opaque>`).
    Event,
}

impl Volatile {
    pub(super) const ALL: [Self; 12] = [
        Self::Rev,
        Self::Txn,
        Self::Cursor,
        Self::SyncTag,
        Self::User,
        Self::Asset,
        Self::Upload,
        Self::Workflow,
        Self::AssetDocument,
        Self::Hook,
        Self::Listener,
        Self::Event,
    ];

    /// The kind of the value a field named `key` carries.
    pub(super) fn of_key(key: &str) -> Option<Self> {
        match key {
            "_rev" | "resultRev" | "previousRev" | "revisionId" | "versionRevisionId" => {
                Some(Self::Rev)
            }
            "transactionId" => Some(Self::Txn),
            "nextCursor" => Some(Self::Cursor),
            "assetId" => Some(Self::Asset),
            "uploadId" => Some(Self::Upload),
            "workflowId" => Some(Self::Workflow),
            "syncTags" | "sanitySyncTags" => Some(Self::SyncTag),
            "listenerName" => Some(Self::Listener),
            "eventId" => Some(Self::Event),
            "members" | "author" | "createdBy" | "createdByUserId" | "userId" | "identity" => {
                Some(Self::User)
            }
            _ => None,
        }
    }

    pub(super) fn prefix(self) -> &'static str {
        self.into()
    }
}
