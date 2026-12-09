//! [`GenerationSource`]: the port [`AccessGenerations`](super::AccessGenerations)
//! reads project access generations and session liveness through, and its
//! adapter over the store's `projects.access_generation` and
//! `public.sessions`. Human review: auth.

use std::future::Future;
use std::pin::Pin;

use liberty_core::ProjectId;
use liberty_store::{AccessGeneration, Catalog, StoreError};
use uuid::Uuid;

/// What [`GenerationSource::generations`] returns: boxed, so the port stays
/// usable as `dyn GenerationSource`.
pub type GenerationsFuture<'a> = Pin<
    Box<dyn Future<Output = Result<Vec<(ProjectId, AccessGeneration)>, StoreError>> + Send + 'a>,
>;

/// What [`GenerationSource::live_sessions`] returns.
pub type LiveSessionsFuture<'a> =
    Pin<Box<dyn Future<Output = Result<Vec<Uuid>, StoreError>> + Send + 'a>>;

/// Where project access generations and sessions are stored. Implemented
/// by [`Catalog`] (one indexed statement each); tests use in-memory tables.
pub trait GenerationSource: Send + Sync + 'static {
    /// The access generation of each existing project among `projects`; a
    /// project that does not exist is left out.
    fn generations<'a>(&'a self, projects: &'a [ProjectId]) -> GenerationsFuture<'a>;

    /// The sessions among `sessions` (`sessions.session_id`) that still
    /// authenticate: not revoked, their user neither disabled nor deleted.
    fn live_sessions<'a>(&'a self, sessions: &'a [Uuid]) -> LiveSessionsFuture<'a>;
}

impl GenerationSource for Catalog {
    fn generations<'a>(&'a self, projects: &'a [ProjectId]) -> GenerationsFuture<'a> {
        Box::pin(self.access_generations(projects))
    }

    fn live_sessions<'a>(&'a self, sessions: &'a [Uuid]) -> LiveSessionsFuture<'a> {
        Box::pin(Catalog::live_sessions(self, sessions))
    }
}
