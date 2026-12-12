//! [`CorsPolicy`]: the operator's CORS settings, fixed at start
//! (`LIBERTY_CORS_ORIGINS`, `LIBERTY_CORS_DEV_PERMISSIVE`). Each project's
//! own origins come from the database (`origins`); this policy adds to them
//! and never opens the global host. Precedence: decision
//! `2026-12-17-cors-from-database`.

use std::collections::{BTreeMap, BTreeSet};

use liberty_core::{Origin, ProjectId};

/// Which browser origins the operator lets call the API with credentials,
/// in addition to each project's own origins.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CorsPolicy {
    /// Origins the operator lists per project (`http://localhost:3333`),
    /// each allowed with credentials, besides the project's stored
    /// origins. The global host allows no origin: a preflight there
    /// carries no project (`X-Sanity-Project-ID` is only on the real
    /// request), so allowing an origin some project lists would let it
    /// send credentialed requests to every other project (security: human
    /// review).
    Allowlist(BTreeMap<ProjectId, BTreeSet<Origin>>),
    /// Every origin is mirrored back. For local development only.
    DevPermissive,
}

impl Default for CorsPolicy {
    /// An empty allowlist: only the projects' stored origins are allowed.
    fn default() -> Self {
        Self::Allowlist(BTreeMap::new())
    }
}

impl CorsPolicy {
    /// Whether `project`'s operator allowlist names `origin` (a request's
    /// `Origin` header text, or a redirect's [`Origin`]) exactly.
    /// Never true under [`CorsPolicy::DevPermissive`], which lists nothing:
    /// the dev login only redirects to origins someone configured.
    pub(crate) fn lists(&self, origin: &str, project: &ProjectId) -> bool {
        match self {
            Self::Allowlist(projects) => projects
                .get(project)
                .is_some_and(|origins| origins.contains(origin)),
            Self::DevPermissive => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(id: &str) -> ProjectId {
        id.parse().unwrap()
    }

    fn allowlist() -> CorsPolicy {
        CorsPolicy::Allowlist(BTreeMap::from([(
            project("p1"),
            BTreeSet::from(["http://localhost:3333".parse::<Origin>().unwrap()]),
        )]))
    }

    #[test]
    fn only_an_allowlist_lists_origins() {
        let origin = "http://localhost:3333";
        assert!(allowlist().lists(origin, &project("p1")));
        assert!(!allowlist().lists(origin, &project("p2")));
        assert!(!allowlist().lists("http://evil.test", &project("p1")));
        assert!(!CorsPolicy::default().lists(origin, &project("p1")));
        assert!(!CorsPolicy::DevPermissive.lists(origin, &project("p1")));
    }
}
