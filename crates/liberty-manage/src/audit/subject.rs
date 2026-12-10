//! [`Subject`]: what a command acts on, as an id: the audit row's `target`
//! and the id a destructive command is confirmed with. Only ids enter it,
//! so the column can never hold free text or a secret.

use std::fmt;

use liberty_core::{
    AccessRequestId, CorsOriginId, DatasetName, DocumentId, GraphqlTag, InviteId, KeyId,
    OrganizationId, ProjectId, ReleaseId, RobotId, UserId, WebhookId,
};
use serde::{Serialize, Serializer};

use crate::tenancy::Target;

/// What a command acts on, by id. Its text (`Display`) is the bare id.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Subject {
    /// The instance itself (`instance`).
    Instance,
    /// An organization.
    Organization(OrganizationId),
    /// A project.
    Project(ProjectId),
    /// A dataset of the row's project, by name.
    Dataset(DatasetName),
    /// A CORS origin of the row's project.
    CorsOrigin(CorsOriginId),
    /// A robot.
    Robot(RobotId),
    /// A user.
    User(UserId),
    /// An invitation.
    Invite(InviteId),
    /// An access request.
    AccessRequest(AccessRequestId),
    /// A webhook.
    Webhook(WebhookId),
    /// A deployed GraphQL API, by tag.
    Graphql(GraphqlTag),
    /// A key-encryption key, by id (never its bytes).
    Key(KeyId),
    /// A content document in the target dataset, by id.
    Document(DocumentId),
    /// A content release in the target dataset, by release id.
    Release(ReleaseId),
}

impl From<Target> for Subject {
    /// The target itself: a dataset by its name, as its project is the
    /// audit row's `project`.
    fn from(target: Target) -> Self {
        match target {
            Target::Instance => Self::Instance,
            Target::Organization(organization) => Self::Organization(organization),
            Target::Project(project) => Self::Project(project),
            Target::Dataset(scope) => Self::Dataset(scope.dataset),
        }
    }
}

impl fmt::Display for Subject {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Instance => f.write_str("instance"),
            Self::Organization(id) => id.fmt(f),
            Self::Project(id) => id.fmt(f),
            Self::Dataset(name) => name.fmt(f),
            Self::CorsOrigin(id) => id.fmt(f),
            Self::Robot(id) => id.fmt(f),
            Self::User(id) => id.fmt(f),
            Self::Invite(id) => id.fmt(f),
            Self::AccessRequest(id) => id.fmt(f),
            Self::Webhook(id) => id.fmt(f),
            Self::Graphql(tag) => tag.fmt(f),
            Self::Key(id) => id.fmt(f),
            Self::Document(id) => id.fmt(f),
            Self::Release(id) => id.fmt(f),
        }
    }
}

impl Serialize for Subject {
    /// The bare id, as `audit_events.target` holds it.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}
