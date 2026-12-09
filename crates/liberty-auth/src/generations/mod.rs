//! [`AccessGenerations`]: this node's view of the access generation of each
//! project it authenticates for (`projects.access_generation`, bumped by the
//! statement that changes a membership or robot membership; decision
//! 2026-12-17-membership-revocation) and of whether each session it cached
//! still authenticates (decision 2026-12-17-session-revocation), so a role
//! change or removal, a revoked session and a disabled or deleted user
//! reach cached credentials and open listeners on every node without a
//! database read per request.
//!
//! - **Stamp:** before a credential is read for a project, the cache takes
//!   the generation this node knows for it ([`AccessGenerations::stamp`];
//!   a project seen for the first time is read once). A cached credential
//!   is served only while its stamp is not older than the known generation
//!   ([`AccessGenerations::is_current`]: one read lock and hash lookup).
//!   The stamp is taken before the read, so a change that commits during
//!   the read still makes the entry stale.
//! - **Sessions:** a session credential's cache entries share one standing
//!   per session (`sessions::Liveness`), followed from the read on: on
//!   every host, an entry is served only while its session was not found
//!   ended (atomic loads only). Users with open listeners keep their
//!   sessions followed and are told when one ends.
//! - **Revalidate:** [`AccessGenerations::revalidate`] reads every followed
//!   project's generation in one statement and which followed sessions
//!   still authenticate in another; the server runs it every
//!   `AuthLimits::access_revalidate`. A change committed at `t` is seen by
//!   every request on the node that starts after the first revalidation
//!   that starts after `t` ends: at most one period plus that pass. A value
//!   read by a lookup that a pass overtook (the pass listed the followed
//!   entries without it) is served only once a later pass confirms it.
//! - **Listeners** [`follow`](AccessGenerations::follow) a project and are
//!   told when its generation moves ([`AccessChange`]) to re-authorize.
//! - **Fail closed:** nothing cached is current after a failed pass (an
//!   error, or past `AuthLimits::access_pass_budget`; every listener checks
//!   its access again) or without a pass that succeeded within two periods
//!   plus that budget (`trust`), nor is a project past
//!   `AuthLimits::access_projects` or a session past
//!   `AuthLimits::token_cache_entries` whose user has no listener.
//! - **Memory:** a project or session unused for longer than the credential
//!   cache's time to live and without listeners is dropped at the next
//!   revalidation; a deleted project is dropped and its listeners told.
//!
//! Human review: auth (revocation latency), concurrency.

mod changes;
mod projects;
mod sessions;
mod source;
mod tracker;
mod trust;

pub use changes::{AccessChange, AccessChanges};
pub(crate) use sessions::{Liveness, SessionOf};
pub use source::{GenerationSource, GenerationsFuture, LiveSessionsFuture};
pub use tracker::{AccessGenerations, Revalidation};
pub use trust::{RevalidationError, Trust};

#[cfg(test)]
mod tests;
