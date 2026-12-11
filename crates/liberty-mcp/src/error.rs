//! The crate's one error type: why the MCP server could not start. A failed
//! tool call is a reply, never an [`Error`] (`reply.rs`).

use liberty_core::McpRequestBelowSpec;
use liberty_manage::CommandName;

use crate::auth::{AuthFailure, TOKEN_ENV};

const TOKEN_HINT: &str = "Use a project token from `liberty token create` for project access or an instance administrator's session token for admin access";

/// Why the MCP server could not be built or started.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// A catalog row's schema cannot be a tool's.
    #[error("{command}: {problem}; fix its input or output type in liberty-manage")]
    Schema {
        /// The row.
        command: CommandName,
        /// What is wrong.
        problem: &'static str,
    },
    /// Two catalog rows map to the same tool name.
    #[error("two catalog rows map to the MCP tool name {name:?}; rename one command")]
    ToolNameClash {
        /// The shared tool name.
        name: String,
    },
    /// A command name is not a portable tool name (`[A-Za-z0-9_-]{1,64}`).
    #[error("MCP tool name {name:?} is not [A-Za-z0-9_-]{{1,64}}; rename the command")]
    ToolNameNotPortable {
        /// The tool name.
        name: String,
    },
    /// The confirmation form for destructive tools is not a valid
    /// elicitation schema (an rmcp change).
    #[error("the confirmation form is not a valid elicitation schema: {problem}")]
    ConfirmForm {
        /// rmcp's refusal.
        problem: &'static str,
    },
    /// The limits do not hold together for MCP.
    #[error(transparent)]
    Limits(#[from] McpRequestBelowSpec),
    /// The HTTP service was given no allowed `Host`: rmcp reads an empty
    /// list as "every host", which DNS rebinding exploits.
    #[error(
        "the MCP HTTP service has no allowed hosts, which would allow every host; list the names it is reached by in HttpConfig::allowed_hosts"
    )]
    NoAllowedHosts,
    /// The configured bearer challenge is not a valid header value.
    #[error(
        "the MCP bearer challenge is not a valid HTTP header value; check the public host and scope"
    )]
    Challenge(#[source] http::header::InvalidHeaderValue),
    /// Issuer-selected projects require a verified access token per request.
    #[error("issuer-selected projects require an OAuth HTTP listener")]
    IssuerRequired,
    /// The local project selection must not be used by a remote client.
    #[error("local project content reads require a dedicated stdio connection")]
    LocalContentOnly,
    /// stdio was started without a token.
    #[error("{TOKEN_ENV} is not set. {TOKEN_HINT}")]
    MissingToken,
    /// The token given to the stdio server was refused.
    #[error("{TOKEN_ENV} was refused. {TOKEN_HINT}")]
    TokenRefused,
    /// The token given to the stdio server could not be checked (busy or
    /// unreadable credential store); the token itself may be fine.
    #[error("{TOKEN_ENV} could not be checked: {0}; start the server again")]
    TokenUnchecked(#[source] AuthFailure),
    /// The MCP session failed.
    #[error("MCP session over stdio failed: {0}")]
    Transport(#[source] Box<dyn std::error::Error + Send + Sync>),
}

impl From<AuthFailure> for Error {
    fn from(failure: AuthFailure) -> Self {
        match failure {
            AuthFailure::Refused | AuthFailure::InsufficientScope => Self::TokenRefused,
            unchecked @ (AuthFailure::Busy | AuthFailure::Unavailable(_)) => {
                Self::TokenUnchecked(unchecked)
            }
        }
    }
}

/// `Result` with this crate's [`Error`].
pub type Result<T> = std::result::Result<T, Error>;
