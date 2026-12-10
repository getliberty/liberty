//! The two proofs a call context is built from: [`Authenticated`] (a
//! network principal whose credential was checked) and `LocalCli` (the
//! in-process `liberty` CLI). A front end cannot build either on its own,
//! so no adapter can claim a principal or the local operator.

use liberty_core::{ContentMcpPolicy, ProjectId, Timestamp};

use crate::principal::identity::Principal;

/// A user or robot whose credential the principal resolver checked.
///
/// Only the resolver builds one: the constructor, `resolved`, is
/// `pub(crate)`, and its one sanctioned caller is the resolver of task MF2
/// (`principal/resolve.rs`), which turns a presented token or session into
/// a principal. With the `testing` feature, which only this crate's own
/// tests may enable (tidy rule `gated-feature`), `for_tests` builds one
/// too.
///
/// ```compile_fail
/// use liberty_manage::{Authenticated, Principal};
/// let forged = Authenticated(Principal::Robot("r".parse().unwrap()));
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Authenticated {
    principal: Principal,
    credential: Credential,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Credential {
    Native(Option<Timestamp>),
    Linked(Option<LinkedGrant>),
    /// A session handed to an origin this project stores: it acts on this
    /// project only (decision `2026-12-18-session-admission-fix`).
    Bound(ProjectId),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct LinkedGrant {
    project: ProjectId,
    content_policy: ContentMcpPolicy,
}

/// What a checked credential presents ([`CredentialSource`](super::CredentialSource)):
/// its principal and, for a session bound to one project (one handed to an
/// origin the project stores; decision `2026-12-18-session-admission-fix`),
/// that project. A principal alone is user-wide.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Presented {
    /// Who the credential proves.
    pub principal: Principal,
    /// The one project a bound session acts on; `None`: user-wide.
    pub bound_project: Option<ProjectId>,
    /// Original password sign-in time for a Console session. Never the request time.
    pub console_login: Option<Timestamp>,
}

impl From<Principal> for Presented {
    fn from(principal: Principal) -> Self {
        Self {
            principal,
            bound_project: None,
            console_login: None,
        }
    }
}

impl Authenticated {
    /// The principal behind a checked credential.
    pub(crate) const fn resolved(principal: Principal) -> Self {
        Self {
            principal,
            credential: Credential::Native(None),
        }
    }

    /// What a checked credential presented, keeping a session's binding on
    /// the proof itself.
    pub(super) fn presented(presented: Presented) -> Self {
        Self {
            principal: presented.principal,
            credential: presented.bound_project.map_or(
                Credential::Native(presented.console_login),
                Credential::Bound,
            ),
        }
    }

    /// Retain the issuer's resource restriction and consented Content MCP
    /// ceiling on the proof itself.
    pub(super) fn linked(
        principal: Principal,
        grant: Option<(ProjectId, ContentMcpPolicy)>,
    ) -> Self {
        Self {
            principal,
            credential: Credential::Linked(grant.map(|(project, content_policy)| LinkedGrant {
                project,
                content_policy,
            })),
        }
    }

    /// Only a Console password session carries this proof.
    pub(crate) const fn console_login(&self) -> Option<Timestamp> {
        match self.credential {
            Credential::Native(login) => login,
            Credential::Linked(_) | Credential::Bound(_) => None,
        }
    }

    /// Only an unselected issuer grant linked to a local person can list choices.
    pub(crate) const fn linked_user(&self) -> bool {
        matches!(
            (&self.principal, &self.credential),
            (Principal::User(_), Credential::Linked(None))
        )
    }

    /// An issuer-selected project, or the project a session is bound to,
    /// restricts every use of this proof.
    pub(crate) const fn granted_project(&self) -> Option<&ProjectId> {
        match &self.credential {
            Credential::Linked(Some(grant)) => Some(&grant.project),
            Credential::Linked(None) | Credential::Native(_) => None,
            Credential::Bound(project) => Some(project),
        }
    }

    /// The Content MCP level consented when an OAuth project grant was issued.
    /// `None` for local/stdio native credentials.
    pub(crate) const fn consented_content_policy(&self) -> Option<ContentMcpPolicy> {
        match &self.credential {
            Credential::Linked(Some(grant)) => Some(grant.content_policy),
            Credential::Linked(None) | Credential::Native(_) | Credential::Bound(_) => None,
        }
    }

    /// The project a bound session acts on (decision
    /// `2026-12-18-session-admission-fix`): a transport refuses it, as
    /// unknown credentials, on any other.
    pub const fn bound_project(&self) -> Option<&ProjectId> {
        match &self.credential {
            Credential::Bound(project) => Some(project),
            Credential::Native(_) | Credential::Linked(_) => None,
        }
    }

    /// A principal as if resolved: for this crate's tests only.
    #[cfg(feature = "testing")]
    pub const fn for_tests(principal: Principal) -> Self {
        Self::resolved(principal)
    }

    /// Who it is.
    pub const fn principal(&self) -> &Principal {
        &self.principal
    }
}

/// Proof that a call comes from the in-process `liberty` CLI, whose
/// operator holds every grant: anyone who can reach the database with the
/// server's credentials is the trust root. It exists only with the
/// `local-cli` feature, which only `liberty-server` (the CLI's crate) may
/// enable in product code (tidy rule `gated-feature`), so the HTTP and MCP
/// adapters cannot name it.
#[cfg(feature = "local-cli")]
#[derive(Debug)]
pub struct LocalCli(());

#[cfg(feature = "local-cli")]
impl LocalCli {
    /// Claims the local operator: for the `liberty` CLI's entry point.
    pub const fn claim() -> Self {
        Self(())
    }
}
