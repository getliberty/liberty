//! What a refused command names by kind, never by value: the resource that
//! is missing or hidden ([`Missing`]), and what a change collides with
//! ([`Conflict`]).

use std::fmt;

use crate::catalog::TargetLevel;

/// The kind of resource hidden or absent. Never carries the requested id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Missing {
    /// A target in the tenancy hierarchy.
    Target(TargetLevel),
    /// An account eligible to receive a grant.
    ActiveUser,
    /// An account, regardless of activation.
    User,
    /// The user's instance administrator grant.
    InstanceAdminGrant,
    /// A CORS origin in the selected project.
    CorsOrigin,
    /// A pending invitation in the selected project, or one the presented
    /// code accepts.
    Invitation,
    /// A role of the selected project.
    Role,
    /// An access request to the selected project.
    AccessRequest,
    /// A direct member of the selected project.
    Member,
    /// A member of the selected organization.
    OrganizationMember,
    /// A robot (API token) of the selected project.
    Robot,
    /// A deployed GraphQL API at the selected dataset and tag.
    GraphqlApi,
    /// A live webhook of the selected project.
    Webhook,
    /// A registered key-encryption key.
    Key,
    /// A content document in the selected dataset.
    Document,
    /// A content release in the selected dataset.
    Release,
}

/// What a change collides with. Never carries the colliding value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Conflict {
    /// The address already has a pending invitation to the project.
    #[error(
        "that e-mail address already has a pending invitation to this project; revoke or reissue it"
    )]
    PendingInvitation,
    /// The invitation's inviter no longer holds a role that may give the
    /// invited role (or is unknown, for an invitation from before its kind
    /// was stored).
    #[error(
        "whoever sent this invitation can no longer give its role; ask a project administrator to invite you again"
    )]
    InviterOutranked,
    /// The accepting user is a member of the project already.
    #[error("you are a member of this project already; the invitation stays pending")]
    AlreadyMember,
    /// An access request to join a project its requester is a member of.
    #[error("you are a member of this project already")]
    RequesterIsMember,
    /// A request for another role by a user who is not a member.
    #[error("only a member of this project can ask for another role; request access instead")]
    RequesterNotMember,
    /// The requester has a pending request of this kind to the project.
    #[error("you have a pending request for this project already; wait for an answer")]
    RequestPending,
    /// The requester's recent request of this kind was declined.
    #[error(
        "your recent request for this project was declined; you can ask again two weeks after you made it"
    )]
    RequestDeclined,
    /// The access request was answered already.
    #[error("this access request was answered already")]
    RequestAnswered,
    /// The access request is older than its lifetime.
    #[error("this access request expired; the user can ask again")]
    RequestExpired,
    /// The project has a live dataset with the name already.
    #[error("the project has a dataset with this name already; choose another name")]
    DatasetExists,
    /// The change would leave the project without a direct administrator.
    #[error("this is the project's last administrator; make another member an administrator first")]
    LastAdministrator,
    /// The change would leave the organization without an administrator.
    #[error(
        "this is the organization's last administrator; make another member an administrator first"
    )]
    LastOrganizationAdministrator,
    /// Another principal administers the instance already, or this
    /// administrator was bootstrapped into another organization.
    #[error(
        "this instance is bootstrapped already; grant more with `liberty user grant-admin` and `liberty org add`"
    )]
    InstanceBootstrapped,
    /// The project lists the origin already (Sanity's documented 409).
    #[error("Duplicate origin already exists for this project")]
    CorsOriginExists,
    /// A live webhook of the project has the name already, ignoring case
    /// (Sanity's documented 409).
    #[error("A webhook with this name already exists in this project")]
    WebhookNameExists,
    /// The key to retire is the active key.
    #[error(
        "this is the active key; rotate to a new key first (`liberty key rotate`), then retire this one once nothing is sealed with it"
    )]
    KeyActive,
    /// Stored values are still sealed with the key to retire.
    #[error(
        "stored values are still sealed with this key; `liberty serve` re-wraps them in the background: retire it once `liberty key list` shows 0 sealed values"
    )]
    KeyInUse,
    /// A rotation would leave a registered, unretired key out of this
    /// process's key file: values sealed with it could not be opened.
    #[error(
        "the key file lacks a registered key that still opens stored values (`liberty key list` names them); restore the key file from its backup, then rotate"
    )]
    KeyNotInFile,
    /// The key is retired: it can never seal or be active again.
    #[error("this key is retired and can never seal again; rotate to a new key")]
    KeyRetired,
    /// The key that sealed the value is not registered or is retired: this
    /// process's key file is out of date or was never registered.
    #[error(
        "this server's key file seals with a key that is not registered or is retired: register it with `liberty key init`, or copy the current key file (`liberty key rotate` wrote it) to this host and restart"
    )]
    SealingKeyRefused,
    /// Another organization already holds that URL slug.
    #[error("an organization with that slug already exists; choose another slug")]
    OrganizationSlugExists,
    /// The `default` organization is reserved for bootstrap and seeding.
    #[error("the default organization cannot be deleted")]
    DefaultOrganization,
    /// The organization still owns one or more projects.
    #[error("this organization still owns projects; delete its projects first")]
    OrganizationHasProjects,
    /// The organization still has unpurged collaboration data.
    #[error("this organization still has unpurged collaboration data; purge it first")]
    OrganizationHasCollaborationData,
    /// The project still has live datasets.
    #[error("this project still has datasets; delete them first")]
    ProjectHasDatasets,
    /// The project still has tombstoned datasets or asset claims awaiting purge.
    #[error(
        "this project still has deleted datasets or asset claims awaiting background purge; wait for purge to finish and retry"
    )]
    ProjectDatasetsPurging,
    /// Promoting a dataset that is not currently configured as a mirror replica.
    #[error("this dataset is not currently a mirror replica")]
    MirrorNotActive,
    /// Promoting a failed or bootstrapping mirror without explicitly forcing cutover.
    #[error(
        "this mirror is in a failed or bootstrapping state; pass force to promote anyway or wait for bootstrap/rebaseline to finish"
    )]
    MirrorFailedRequiresForce,
    /// Time-travel fork requested a point pruned by dataset history retention.
    #[error("requested history point has been pruned by retention")]
    ForkHistoryPruned,
    /// Time-travel fork named a transaction id not present in sequenced history.
    #[error("requested revision was not found in the source dataset's sequenced history")]
    ForkRevisionNotFound,
    /// Fork targeted a mirrored source dataset that is still bootstrapping or failed.
    #[error(
        "this mirrored dataset cannot be forked while bootstrapping or failed; wait for baseline to complete or repair the mirror first"
    )]
    ForkMirrorNotReady,
    /// Fork referenced an asset whose backing blob has been deleted or is being collected.
    #[error("an asset referenced by the fork has an unavailable or garbage-collected blob")]
    ForkAssetUnavailable,
}

impl fmt::Display for Missing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Target(level) => crate::tenancy::noun(*level),
            Self::ActiveUser => "active user",
            Self::User => "user",
            Self::InstanceAdminGrant => "user's instance administrator grant",
            Self::CorsOrigin => "cors origin",
            Self::Invitation => "invitation",
            Self::Role => "role",
            Self::AccessRequest => "access request",
            Self::Member => "member",
            Self::OrganizationMember => "organization member",
            Self::Robot => "token",
            Self::GraphqlApi => "GraphQL API",
            Self::Webhook => "hook",
            Self::Key => "key",
            Self::Document => "document",
            Self::Release => "release",
        })
    }
}
