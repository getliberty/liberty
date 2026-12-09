//! [`ProjectReach`]: every project a credential is valid in, answered once
//! for a whole project list (`GET /projects` on the global host, task Q8)
//! instead of one [`Authenticator::authenticate`] per project of the
//! instance. Human review: auth.
//!
//! [`Authenticator::authenticate`]: crate::Authenticator::authenticate

use std::collections::BTreeSet;
use std::future::Future;
use std::pin::Pin;

use liberty_core::{ProjectId, UserId};

use crate::authenticator::AuthError;
use crate::identity::Identity;

/// What [`Authenticator::reach`](crate::Authenticator::reach) returns:
/// boxed, so the port stays usable as `dyn Authenticator`.
pub type ReachFuture<'a> =
    Pin<Box<dyn Future<Output = Result<ProjectReach, AuthError>> + Send + 'a>>;

/// Where credentials are valid, without naming a project.
///
/// **Security:** a reach agrees with
/// [`Authenticator::authenticate`](crate::Authenticator::authenticate): a
/// project is reached exactly when `authenticate(Some(project), …)` would
/// accept the same credentials. There is no "every project" case on
/// purpose: no data-plane credential is valid in every project (the dev
/// token names its projects; a robot is bound to one), and such a reach
/// would bring the per-project fan-out back (decision
/// `2026-12-14-project-reach-port`; adding one needs a new decision).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectReach {
    /// No project: anonymous requests, unknown tokens, and robot tokens
    /// (each is bound to a project the request names).
    Nowhere,
    /// Exactly `projects`, as `identity` in each (the dev token).
    Listed {
        /// The projects the credentials are valid in.
        projects: BTreeSet<ProjectId>,
        /// The identity they prove in each of them.
        identity: Identity,
    },
    /// Each project where `user` holds a direct membership
    /// (`public.memberships`), with that membership's role (a session):
    /// the caller reads them once.
    Memberships(UserId),
}
