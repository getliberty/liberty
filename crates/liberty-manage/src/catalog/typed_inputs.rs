//! The one auditable list of commands whose deserialized field types enforce
//! every input constraint, so [`Validate`] needs no extra check beyond serde
//! decoding. Every other command implements [`Validate`] directly beside its
//! handler, and `tests/it/catalog/validation.rs` asserts that no command listed
//! here hides an unconstrained raw string field without a recorded reason.

use crate::command::access_requests as requests;
use crate::command::{
    content, cors, datasets, graphql, hooks, instance, invites, me, members, org_members,
    organizations, permissions, projects, schemas, tokens,
};
use crate::error::ValidationError;
use crate::service::Validate;

macro_rules! typed_inputs {
    ($($input:path),* $(,)?) => {
        $(
            impl Validate for $input {
                fn validate(&self) -> std::result::Result<(), ValidationError> {
                    Ok(())
                }
            }
        )*
    };
}

typed_inputs! {
    content::ReleaseCreate,
    content::ReleasePublish,
    content::ReleaseUnschedule,
    content::ReleaseArchive,
    content::ReleaseUnarchive,
    content::ReleaseDelete,

    organizations::List,
    organizations::Get,
    organizations::Delete,
    org_members::List,
    org_members::Remove,

    projects::List,
    projects::Choices,
    projects::Get,
    projects::Overview,
    instance::ProjectUsage,
    projects::SetContentPolicy,
    projects::Delete,

    datasets::List,
    datasets::Delete,
    datasets::MirrorStatus,
    datasets::MirrorPromote,
    datasets::AliasList,

    schemas::List,
    schemas::Get,

    cors::List,
    cors::Delete,

    permissions::List,
    permissions::Check,
    me::Get,

    tokens::List,
    tokens::Delete,
    tokens::Rotate,
    tokens::RoleList,

    members::List,
    members::Remove,

    invites::List,
    invites::Reissue,
    invites::Revoke,
    invites::Accept,

    requests::Mine,
    requests::State,
    requests::List,
    requests::Decline,

    graphql::List,
    graphql::Validate,
    graphql::Undeploy,

    hooks::List,
    hooks::Get,
    hooks::Delete,
    hooks::Attempt,
    hooks::ListNetworks,

    instance::AuditList,
    instance::Metrics,
    instance::MetricsHistory,
    instance::KeyList,
    instance::KeyInit,
    instance::KeyRotate,
    instance::KeyRewrap,
    instance::KeyRetire,
    instance::GrantAdmin,
    instance::RevokeAdmin,
    instance::RevokeSessions,
    instance::AdminBootstrap,
}
