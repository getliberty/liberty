//! The crate's one error type: why a management command did not run, and
//! the one mapping of each reason to an HTTP status.
//! - `input`: a refused input, by field and never by value.
//! - `kinds`: what is missing ([`Missing`]) and what a change collides with
//!   ([`Conflict`]), named by kind and never by value.

use std::time::Duration;

use liberty_core::ContentMcpPolicy;
use liberty_store::StoreError;
use liberty_wire::error::codes::ErrorCode;

use crate::audit::Subject;
use crate::catalog::{CommandName, Requirement};
use crate::service::{Channel, ConfirmQuestion};

mod input;
mod kinds;

pub use input::InputError;
pub use kinds::{Conflict, Missing};

/// Why a management command did not run.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// No command has this name.
    #[error("unknown management command {name:?}; the catalog lists every command")]
    UnknownCommand {
        /// The name asked for.
        name: String,
    },
    /// The command exists, but this front end does not offer it.
    #[error("{command} is not offered over {channel}")]
    NotOffered {
        /// The command.
        command: CommandName,
        /// The front end it was asked through.
        channel: Channel,
    },
    /// The caller ran too many commands of this kind in the current window.
    #[error("too many management commands; retry in {} s", retry_after.as_secs().max(1))]
    RateLimited {
        /// When the caller's window ends.
        retry_after: Duration,
    },
    /// The target does not exist, or it lies outside the caller's tenancy:
    /// the two are indistinguishable by design.
    #[error("{0} not found")]
    NotFound(Missing),
    /// The caller does not hold what the command requires.
    #[error("{}", forbidden_message(*.missing))]
    Forbidden {
        /// The requirement the caller does not meet.
        missing: Requirement,
    },
    /// The caller holds the command's grant, but the role it would assign,
    /// or the role of the member it would change, holds more than the
    /// caller does (`policy::RoleCeiling`).
    #[error(
        "role {role:?} holds grants you do not: only a caller holding all of them may assign it or change a member who has it; ask a project administrator"
    )]
    AboveRoleCeiling {
        /// The role's stored name.
        role: String,
    },
    /// The change collides with what the project holds now.
    #[error("{0}")]
    Conflict(Conflict),
    /// The caller holds as many pending access requests as one account
    /// may (`ManagementLimits::MAX_PENDING_ACCESS_REQUESTS`).
    #[error(
        "you have {limit} pending access requests, the most one account may hold; wait for an answer before asking again"
    )]
    TooManyPending {
        /// The cap.
        limit: i64,
    },
    /// The input is refused.
    #[error(transparent)]
    Invalid(#[from] ValidationError),
    /// A destructive command over a generated front end (the `liberty`
    /// CLI, MCP, the console) names the id it deletes in `confirm`, and
    /// this call did not: the question to ask. Boxed to keep [`Error`]
    /// small.
    #[error(
        "{} deletes `{}` in `{}`: confirm with that id to run it",
        .0.command,
        .0.subject,
        .0.place
    )]
    ConfirmationRequired(Box<ConfirmQuestion>),
    /// A confirmation answered a question about another row: the id was
    /// deleted and created again since. Nothing ran.
    #[error(
        "{command}: `{subject}` was deleted and created again since it was confirmed; nothing was deleted. Run the command again to confirm the current one"
    )]
    ConfirmationStale {
        /// The command.
        command: CommandName,
        /// The id the confirmation named.
        subject: Subject,
    },
    /// `token.rotate` by a caller that is not an API token (a user's
    /// session, the local operator): only a robot rotates its own token.
    #[error(
        "The token is not an API token and cannot be rotated. Personal tokens are renewed by logging in again"
    )]
    NotAnApiToken,
    /// The command's task has not landed yet.
    #[error("{command} is not implemented yet")]
    NotImplemented {
        /// The command.
        command: CommandName,
    },
    /// The command's output could not be encoded as JSON.
    #[error("encoding the output of {command}: {source}")]
    Output {
        /// The command.
        command: CommandName,
        /// The encoder's error.
        source: serde_json::Error,
    },
    /// The audit row's change could not be encoded as JSON.
    #[error("encoding the audit change of {command}: {source}")]
    AuditChange {
        /// The command.
        command: CommandName,
        /// The encoder's error.
        source: serde_json::Error,
    },
    /// A webhook with a secret or custom headers, and no key file to seal
    /// them with: nothing is stored in clear.
    #[error(
        "webhook secrets and headers are stored sealed and this instance has no key file: create a key file with `liberty key init`, set LIBERTY_KEY_FILE to it and restart, or leave out the secret and headers"
    )]
    KeysUnavailable,
    /// This process's key file does not match the key registry: its
    /// primary (last) key is not the active key. Nothing is sealed until it
    /// does.
    #[error("{}", stale_key_message(primary, active.as_ref()))]
    KeyFileStale {
        /// The key file's primary key.
        primary: liberty_core::KeyId,
        /// The registry's active key; `None` when none is registered.
        active: Option<liberty_core::KeyId>,
    },
    /// Sealing or opening a stored secret failed.
    #[error("sealing a webhook secret: {0}")]
    Seal(#[from] crate::secrets::SealError),
    /// A content read failed internally. Keep provider details out of replies.
    #[error("the content service could not complete this read")]
    ContentRead(#[source] Box<dyn std::error::Error + Send + Sync>),
    /// A content write failed internally. Keep provider details out of replies.
    #[error("the content service could not complete this write")]
    ContentWrite(#[source] Box<dyn std::error::Error + Send + Sync>),
    /// The operation did not finish within the server's time limit.
    #[error("the operation did not finish within the server's time limit")]
    Timeout,
    /// The service is temporarily overloaded or unavailable; retry later.
    #[error("the service is temporarily unavailable; retry later")]
    Unavailable,
    /// The project's Content MCP ceiling (or the remote grant's consented level)
    /// does not permit this operation.
    #[error("project Content MCP policy is `{effective}`; this operation requires `{required}`")]
    ContentPolicyDenied {
        /// The minimum Content MCP policy required by the operation.
        required: ContentMcpPolicy,
        /// The effective Content MCP ceiling (`min(project_policy, grant_policy)`).
        effective: ContentMcpPolicy,
    },
    /// The store failed.
    #[error(transparent)]
    Store(#[from] StoreError),
}

/// Why a command's input is refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ValidationError {
    /// The input does not match the command's schema: an unknown field, a
    /// wrong type or a malformed id.
    #[error(transparent)]
    Input(InputError),
    /// One field's value is refused.
    #[error("invalid {field}: {reason}")]
    Field {
        /// The field.
        field: &'static str,
        /// Why.
        reason: String,
    },
}

/// `Result` with this crate's [`Error`].
pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    /// Nominal management status before a transport masks tenant details.
    pub fn http_status(&self) -> u16 {
        self.wire_code().status_u16()
    }

    /// The nominal wire category. Public routes can mask a missing grant
    /// as an absent resource to avoid exposing tenancy.
    ///
    /// A missing grant is 401, as Sanity's webhooks API documents it (plan
    /// Q23). unverified: settle with fixture `mgmt-missing-grant-status`.
    pub fn wire_code(&self) -> ErrorCode {
        match self {
            // `KeysUnavailable`: the call succeeds here without a secret or headers.
            Self::Invalid(_) | Self::ConfirmationRequired(_) | Self::KeysUnavailable => {
                ErrorCode::ManagementInput
            }
            Self::Forbidden { .. } | Self::AboveRoleCeiling { .. } => ErrorCode::Unauthorized,
            Self::Conflict(_) => ErrorCode::ManagementConflict,
            Self::UnknownCommand { .. } | Self::NotOffered { .. } | Self::NotFound(_) => {
                ErrorCode::NotFound
            }
            Self::ConfirmationStale { .. } => ErrorCode::ManagementConfirmationStale,
            Self::RateLimited { .. } | Self::TooManyPending { .. } => {
                ErrorCode::TooManyManagementRequests
            }
            Self::Timeout => ErrorCode::Timeout,
            Self::Unavailable => ErrorCode::Unavailable,
            // `KeyFileStale`: the server's own configuration, never the caller's.
            Self::Output { .. }
            | Self::AuditChange { .. }
            | Self::KeyFileStale { .. }
            | Self::Store(_)
            | Self::Seal(_)
            | Self::ContentRead(_)
            | Self::ContentWrite(_) => ErrorCode::Internal,
            Self::NotImplemented { .. } => ErrorCode::NotImplemented,
            Self::NotAnApiToken | Self::ContentPolicyDenied { .. } => {
                ErrorCode::ManagementForbidden
            }
        }
    }
}

fn stale_key_message(
    primary: &liberty_core::KeyId,
    active: Option<&liberty_core::KeyId>,
) -> String {
    match active {
        Some(active) => format!(
            "the key file's primary key `{primary}` is not the instance's active key `{active}`: copy the current key file (`liberty key rotate` wrote it) to this host and restart"
        ),
        None => format!(
            "the key file's primary key `{primary}` is not registered: run `liberty key init` on the server host"
        ),
    }
}

fn forbidden_message(missing: Requirement) -> String {
    match missing {
        Requirement::Grant(permission) | Requirement::FilterByGrant(permission) => {
            format!("User must have grant {permission} to perform this operation")
        }
        Requirement::ProjectPermission(permission) => {
            format!("User must be able to {}", permission.as_str())
        }
        Requirement::InstanceAdmin(_) => {
            "User must be a Liberty instance administrator to perform this operation".to_owned()
        }
        Requirement::Holder => {
            "The presented credential does not authorize this operation".to_owned()
        }
        Requirement::ContentRead => "Project content access required".to_owned(),
        Requirement::ContentWrite(level) => {
            format!("Project Content MCP access at level `{level}` required")
        }
        Requirement::LocalOperator => {
            "Only the local `liberty` CLI may perform this operation".to_owned()
        }
    }
}
