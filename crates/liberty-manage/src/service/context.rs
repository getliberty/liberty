//! What a front end tells the pipeline about a call ([`CallContext`]), how
//! to run it ([`Mode`]) and what comes back ([`Outcome`]).
//!
//! A context is built only from a proof of who calls: [`Authenticated`]
//! for HTTP, console and MCP, `LocalCli` for the `liberty` CLI. Its fields are
//! private, so the channel follows from the proof: the local operator is
//! only ever on the CLI, and a network principal never is.

use std::fmt;

use liberty_store::{AuditActorKind, AuditFrontEnd};
use serde::{Serialize, Serializer};
use uuid::Uuid;

use crate::audit::AuditEvent;
use crate::catalog::FrontEnd;
use crate::policy::Memberships;
#[cfg(feature = "local-cli")]
use crate::principal::LocalCli;
use crate::principal::{Authenticated, Principal};
use crate::service::client::ClientKey;

/// Who calls, through which front end, from where.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallContext {
    caller: Caller,
    resolved_memberships: Option<Memberships>,
    synthetic_dev: bool,
    request_id: RequestId,
    client: ClientKey,
}

/// Who calls, and through which front end.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Caller {
    Http(Authenticated),
    Mcp(Authenticated),
    Console(Authenticated),
    #[cfg_attr(
        not(feature = "local-cli"),
        expect(dead_code, reason = "only `CallContext::local_cli` builds it")
    )]
    LocalCli {
        os_user: String,
    },
}

impl CallContext {
    const fn from_caller(
        caller: Caller,
        resolved_memberships: Option<Memberships>,
        synthetic_dev: bool,
        request_id: RequestId,
        client: ClientKey,
    ) -> Self {
        Self {
            caller,
            resolved_memberships,
            synthetic_dev,
            request_id,
            client,
        }
    }

    /// A call over HTTP (`liberty-api`) from `client`.
    pub fn http(caller: Authenticated, request_id: RequestId, client: ClientKey) -> Self {
        Self::from_caller(Caller::Http(caller), None, false, request_id, client)
    }

    pub(crate) fn http_resolved(
        caller: Authenticated,
        memberships: Memberships,
        synthetic_dev: bool,
        request_id: RequestId,
        client: ClientKey,
    ) -> Self {
        let caller = Caller::Http(caller);
        Self::from_caller(caller, Some(memberships), synthetic_dev, request_id, client)
    }

    /// A call over MCP (`liberty-mcp`) from `client` (`ClientKey::LOCAL`
    /// over stdio).
    pub fn mcp(caller: Authenticated, request_id: RequestId, client: ClientKey) -> Self {
        Self::from_caller(Caller::Mcp(caller), None, false, request_id, client)
    }

    pub(crate) fn mcp_resolved(
        caller: Authenticated,
        memberships: Memberships,
        request_id: RequestId,
        client: ClientKey,
    ) -> Self {
        Self::from_caller(
            Caller::Mcp(caller),
            Some(memberships),
            false,
            request_id,
            client,
        )
    }

    /// A call over the Console: for this crate's own tests only.
    #[cfg(feature = "testing")]
    pub fn console(caller: Authenticated, request_id: RequestId, client: ClientKey) -> Self {
        Self::from_caller(Caller::Console(caller), None, false, request_id, client)
    }

    pub(crate) fn console_resolved(
        caller: Authenticated,
        memberships: Memberships,
        client: ClientKey,
    ) -> Self {
        let caller = Caller::Console(caller);
        Self::from_caller(caller, Some(memberships), false, RequestId::new(), client)
    }

    /// A call of the local operator, `os_user`, on the `liberty` CLI.
    #[cfg(feature = "local-cli")]
    pub fn local_cli(_proof: LocalCli, os_user: String) -> Self {
        let caller = Caller::LocalCli { os_user };
        Self::from_caller(caller, None, false, RequestId::new(), ClientKey::LOCAL)
    }

    pub(crate) const fn is_synthetic_dev(&self) -> bool {
        self.synthetic_dev
    }

    /// Memberships pre-resolved once for this request by `PrincipalResolver`,
    /// when built via `ResolvedCaller::into_*_context`.
    pub(crate) const fn resolved_memberships(&self) -> Option<&Memberships> {
        self.resolved_memberships.as_ref()
    }

    /// The front end the call came through.
    pub const fn channel(&self) -> Channel {
        match self.caller {
            Caller::Http(_) => Channel::Http,
            Caller::Console(_) => Channel::Generated(FrontEnd::Console),
            Caller::Mcp(_) => Channel::Generated(FrontEnd::Mcp),
            Caller::LocalCli { .. } => Channel::Generated(FrontEnd::Cli),
        }
    }

    /// The call's request id, for the audit log.
    pub const fn request_id(&self) -> RequestId {
        self.request_id
    }

    pub(crate) const fn mcp_caller(&self) -> Option<&Authenticated> {
        match &self.caller {
            Caller::Mcp(auth) => Some(auth),
            _ => None,
        }
    }

    pub(crate) const fn authenticated(&self) -> Option<&Authenticated> {
        match &self.caller {
            Caller::Http(auth) | Caller::Console(auth) | Caller::Mcp(auth) => Some(auth),
            Caller::LocalCli { .. } => None,
        }
    }

    pub(super) const fn granted_project(&self) -> Option<&liberty_core::ProjectId> {
        match self.authenticated() {
            Some(auth) => auth.granted_project(),
            None => None,
        }
    }

    /// The consented Content MCP ceiling carried by a remote OAuth project
    /// grant, if any.
    pub(super) const fn consented_content_policy(&self) -> Option<liberty_core::ContentMcpPolicy> {
        match self.authenticated() {
            Some(auth) => auth.consented_content_policy(),
            None => None,
        }
    }

    /// The project a bound session acts on ([`Authenticated::bound_project`]).
    pub(super) const fn bound_project(&self) -> Option<&liberty_core::ProjectId> {
        match self.authenticated() {
            Some(auth) => auth.bound_project(),
            None => None,
        }
    }

    /// The network principal; `None` for the local operator.
    pub(crate) const fn principal(&self) -> Option<&Principal> {
        match self.authenticated() {
            Some(auth) => Some(auth.principal()),
            None => None,
        }
    }

    /// The audit log's `actor_kind` and `actor_id`.
    pub(crate) fn actor(&self) -> (AuditActorKind, &str) {
        match &self.caller {
            Caller::Http(auth) | Caller::Console(auth) | Caller::Mcp(auth) => {
                let principal = auth.principal();
                (crate::principal::actor_kind(principal), principal.id())
            }
            Caller::LocalCli { os_user } => (AuditActorKind::LocalOperator, os_user),
        }
    }

    /// Where the call came from, for rate limits.
    pub(crate) const fn client(&self) -> &ClientKey {
        &self.client
    }
}

/// The front end a call came through: HTTP, or one generated from the
/// catalog. The audit log's `front_end`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Channel {
    /// HTTP (`liberty-api`): Sanity's management API, and Liberty's own
    /// pages.
    Http,
    /// A generated management front end.
    Generated(FrontEnd),
}

impl Channel {
    /// The audit log's `front_end` (the store spells it).
    pub const fn audit_front_end(self) -> AuditFrontEnd {
        match self {
            Self::Http | Self::Generated(FrontEnd::Console) => AuditFrontEnd::Http,
            Self::Generated(FrontEnd::Cli) => AuditFrontEnd::Cli,
            Self::Generated(
                FrontEnd::Mcp | FrontEnd::ProjectContent | FrontEnd::LinkedDiscovery,
            ) => AuditFrontEnd::Mcp,
        }
    }
}

impl fmt::Display for Channel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.audit_front_end().as_str())
    }
}

impl Serialize for Channel {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.audit_front_end().serialize(serializer)
    }
}

/// The id of one call: a `UUIDv7`, so ids sort by time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(transparent)]
pub struct RequestId(Uuid);

impl RequestId {
    /// A fresh id.
    pub fn new() -> Self {
        Self(Uuid::now_v7())
    }
}

impl Default for RequestId {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for RequestId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// Whether a write changes anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Mode {
    /// Make the change.
    Apply,
    /// Authorize and validate, then answer the audit row the change would
    /// write; write nothing. A read runs as usual.
    DryRun,
}

/// What a command answers.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome<T> {
    /// It ran; its output.
    Applied(T),
    /// A dry run: the audit row the change would write.
    WouldApply(Box<AuditEvent>),
}
