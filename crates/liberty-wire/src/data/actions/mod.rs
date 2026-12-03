//! `/data/actions`: the request, the response and
//! every action body. Converting them to domain actions is
//! `liberty-mutate`'s job (W6b).
//!
//! ## Modules
//!
//! - `request`: [`ActionsRequest`], [`Action`] (tagged by `actionType`),
//!   [`ActionsResponse`].
//! - `document`: document and version action bodies.
//! - `target`: the actions that name a draft or version under `draftId` or `versionId`.
//! - `release`: release action bodies.
//! - `variant`: content variant definition and document variant action bodies.

mod document;
mod release;
mod request;
mod target;
mod variant;

pub use document::{
    CreateAction, DeleteAction, IfExists, ReplaceDraftAction, VersionCreateAction,
    VersionDiscardAction, VersionReplaceAction, VersionUnpublishAction,
};
pub use release::{
    ReleaseCreateAction, ReleaseEditAction, ReleaseIfExists, ReleaseImportAction,
    ReleaseScheduleAction, ReleaseStepAction,
};
pub use request::{Action, ActionsRequest, ActionsResponse};
pub use target::{
    DiscardAction, EditAction, PublishAction, TargetIdError, UnpublishAction, target_id,
};
pub use variant::{
    DocumentVariantCreateAction, DocumentVariantDeleteAction, DocumentVariantEditAction,
    DocumentVariantPublishAction, DocumentVariantUnpublishAction, VariantDefinitionCreateAction,
    VariantDefinitionDeleteAction, VariantDefinitionEditAction,
};
