//! Typed domain inputs and outputs of [`crate::plan_release`].

use liberty_core::{DocumentId, ReleaseId, ReleaseState, Rev, Timestamp};
use liberty_value::Value;

use crate::{CompiledPatch, Mutation, StoredDocument};

/// The content release actions, by kind, used in the transition table and
/// [`crate::ReleaseError::InvalidTransition`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReleaseActionKind {
    /// `sanity.action.release.create`.
    Create,
    /// `sanity.action.release.edit`.
    Edit,
    /// `sanity.action.release.publish`.
    Publish,
    /// `sanity.action.release.archive`.
    Archive,
    /// `sanity.action.release.unarchive`.
    Unarchive,
    /// `sanity.action.release.schedule`.
    Schedule,
    /// `sanity.action.release.unschedule`.
    Unschedule,
    /// `sanity.action.release.delete`.
    Delete,
    /// `sanity.action.release.import`.
    Import,
}

/// `sanity.action.release.import`'s policy when the release already exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReleaseIfExists {
    /// Fail with [`crate::ReleaseError::AlreadyExists`].
    Fail,
    /// Keep the existing release unchanged.
    Ignore,
    /// Replace the existing release document.
    Replace,
}

/// One typed content release action (`sanity.action.release.*`).
#[derive(Debug, Clone)]
pub enum ReleaseAction {
    /// `sanity.action.release.create`.
    Create {
        /// Bare release id.
        release: ReleaseId,
        /// Optional release metadata object (`release/metadata.rs` supplies
        /// `{"releaseType":"undecided"}` when `None`).
        metadata: Option<Value>,
    },
    /// `sanity.action.release.edit`.
    Edit {
        /// Bare release id.
        release: ReleaseId,
        /// Compiled patch whose paths must stay under `metadata`.
        patch: CompiledPatch,
        /// Optional optimistic concurrency guard on the release's `_rev`.
        if_revision: Option<Rev>,
    },
    /// `sanity.action.release.publish`.
    Publish {
        /// Bare release id.
        release: ReleaseId,
        /// Optional optimistic concurrency guard on the release's `_rev`.
        if_revision: Option<Rev>,
    },
    /// `sanity.action.release.archive`.
    Archive {
        /// Bare release id.
        release: ReleaseId,
        /// Optional optimistic concurrency guard on the release's `_rev`.
        if_revision: Option<Rev>,
    },
    /// `sanity.action.release.unarchive`.
    Unarchive {
        /// Bare release id.
        release: ReleaseId,
        /// Optional optimistic concurrency guard on the release's `_rev`.
        if_revision: Option<Rev>,
    },
    /// `sanity.action.release.schedule`.
    Schedule {
        /// Bare release id.
        release: ReleaseId,
        /// Scheduled publish timestamp; a past time publishes immediately.
        publish_at: Timestamp,
    },
    /// `sanity.action.release.unschedule`.
    Unschedule {
        /// Bare release id.
        release: ReleaseId,
        /// Optional optimistic concurrency guard on the release's `_rev`.
        if_revision: Option<Rev>,
    },
    /// `sanity.action.release.delete`.
    Delete {
        /// Bare release id.
        release: ReleaseId,
        /// Optional optimistic concurrency guard on the release's `_rev`.
        if_revision: Option<Rev>,
    },
    /// `sanity.action.release.import`.
    Import {
        /// Bare release id.
        release: ReleaseId,
        /// Full `system.release` document to import.
        document: Value,
        /// What to do when `_.releases.<release>` already exists.
        if_exists: ReleaseIfExists,
    },
}

impl ReleaseAction {
    /// The bare release id targeted by this action.
    pub fn release_id(&self) -> &ReleaseId {
        match self {
            Self::Create { release, .. }
            | Self::Edit { release, .. }
            | Self::Publish { release, .. }
            | Self::Archive { release, .. }
            | Self::Unarchive { release, .. }
            | Self::Schedule { release, .. }
            | Self::Unschedule { release, .. }
            | Self::Delete { release, .. }
            | Self::Import { release, .. } => release,
        }
    }

    /// The action's kind for transition-table checks and error reporting.
    pub fn kind(&self) -> ReleaseActionKind {
        match self {
            Self::Create { .. } => ReleaseActionKind::Create,
            Self::Edit { .. } => ReleaseActionKind::Edit,
            Self::Publish { .. } => ReleaseActionKind::Publish,
            Self::Archive { .. } => ReleaseActionKind::Archive,
            Self::Unarchive { .. } => ReleaseActionKind::Unarchive,
            Self::Schedule { .. } => ReleaseActionKind::Schedule,
            Self::Unschedule { .. } => ReleaseActionKind::Unschedule,
            Self::Delete { .. } => ReleaseActionKind::Delete,
            Self::Import { .. } => ReleaseActionKind::Import,
        }
    }

    /// Optional `ifRevisionID` precondition carried by this action.
    pub(crate) fn if_revision(&self) -> Option<&Rev> {
        match self {
            Self::Edit { if_revision, .. }
            | Self::Publish { if_revision, .. }
            | Self::Archive { if_revision, .. }
            | Self::Unarchive { if_revision, .. }
            | Self::Unschedule { if_revision, .. }
            | Self::Delete { if_revision, .. } => if_revision.as_ref(),
            Self::Create { .. } | Self::Schedule { .. } | Self::Import { .. } => None,
        }
    }
}

/// The snapshot view of a release and its documents passed into [`crate::plan_release`].
#[derive(Debug, Clone, Copy)]
pub struct ReleaseView<'a> {
    /// The `_.releases.<id>` document, if it exists.
    pub release: Option<&'a StoredDocument>,
    /// Every `versions.<id>.*` document currently belonging to the release.
    pub versions: &'a [StoredDocument],
    /// The corresponding published documents referenced by the release's versions.
    ///
    /// [`crate::plan_release`] does not require this slice to be populated for
    /// `publish`, `archive`, or `unarchive`, so store callers may pass `&[]`
    /// to avoid loading published documents during large release commits (RB1).
    pub published: &'a [StoredDocument],
}

/// How the store should update `public.release_schedules` in the same commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScheduleChange {
    /// Leave any schedule row untouched.
    Keep,
    /// Upsert the release's schedule row with this `publish_at`.
    Set(Timestamp),
    /// Delete any schedule row for this release.
    Clear,
}

/// The pure execution plan returned by [`crate::plan_release`].
#[derive(Debug, Clone)]
pub struct ReleasePlan {
    /// Mutations to apply atomically inside one `Store::commit`.
    pub mutations: Vec<Mutation>,
    /// The release's resulting lifecycle state.
    pub state: ReleaseState,
    /// Change to `public.release_schedules` applied in the same commit.
    pub schedule: ScheduleChange,
    /// Document versions `unarchive` needs restored from history before committing.
    ///
    /// Store callers resolve each id via `HistoryPoint::LastRevision` (the last
    /// non-deleted body prior to archiving).
    pub needs_history: Vec<DocumentId>,
}
