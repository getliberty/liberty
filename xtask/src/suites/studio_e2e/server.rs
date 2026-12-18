//! The Liberty the suite runs against: the shared in-process server
//! (`crate::harness`) for the dev identity, answering for Sanity's API
//! hosts (which the reverse proxy keeps in `Host`), over either [`E2E_DATABASE`]
//! or a fresh database for a restricted user session, with the Studio's origin as the project's one CORS
//! origin. And the guard that the Studio port is free.

use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;

use anyhow::{Context as _, bail};
use camino::Utf8Path;
use liberty_api::CorsPolicy;

use crate::devenv::{DevEnv, SEED_DOCUMENTS_PATH};
use crate::harness::{self, DatabaseChoice, Server, ServerSpec, identity_catalog, identity_user};
use crate::intercept::served_suffixes;
use crate::process::listening;

/// The database Studio e2e runs serve from: emptied when a run starts,
/// kept after it so what the run wrote can be inspected (on the test
/// Postgres, `cargo xtask testdb env`, as `liberty_e2e_<checkout hash>`).
const E2E_DATABASE: &str = "liberty_e2e";

/// The port of the Studio the suite's Playwright config serves
/// (`SANITY_E2E_BASE_URL` defaults to `http://localhost:3339`).
const STUDIO_PORT: u16 = 3339;

/// The only origin allowed for the Studio server.
pub(super) fn origin() -> String {
    format!("http://localhost:{STUDIO_PORT}")
}

/// All Sanity Studio project features (design spec §9.3; matching Studio's
/// `FEATURES` map in `useFeatureEnabled.ts`), enabled via project
/// configuration on the seeded e2e project.
const E2E_PROJECT_FEATURES: &[&str] = &[
    "contentReleases",
    "studioComments",
    "crossDatasetReferences",
    "scheduledPublishing",
    "sanityTasks",
    "singleDocRelease",
    "contentVariants",
];

/// Fails when something already listens on the Studio port: Playwright's
/// `webServer` would reuse it, and a Studio started outside the harness runs
/// without the Node DNS shim, so nothing would keep it off real Sanity.
pub(super) async fn refuse_running_studio() -> anyhow::Result<()> {
    for ip in ["127.0.0.1", "::1"] {
        let addr = SocketAddr::new(
            ip.parse().context("parsing a loopback address")?,
            STUDIO_PORT,
        );
        if listening(addr).await {
            bail!(
                "port {STUDIO_PORT} is already in use ({addr}); Playwright would reuse that \
                 server instead of starting the Studio inside the interception harness. Stop it \
                 (find it with `lsof -nP -iTCP:{STUDIO_PORT} -sTCP:LISTEN`) and run again"
            );
        }
    }
    Ok(())
}

/// Starts the suite's Liberty in process; [`Server::stop`] stops it.
pub(super) async fn start(
    workspace_root: &Utf8Path,
    authentication: harness::Authentication<'_>,
    ca: &crate::intercept::TestCa,
) -> anyhow::Result<Server> {
    let identity = DevEnv::load()?.identity;
    let catalog = identity_catalog(&identity)?;
    let suffixes = served_suffixes();
    // The Studio is the only browser origin, and only on the dev project's
    // host (security: human review).
    let studio: liberty_core::Origin = origin()
        .parse()
        .context("the Studio origin is not an exact browser origin")?;
    let cors = CorsPolicy::Allowlist(BTreeMap::from_iter(
        catalog
            .keys()
            .map(|project| (project.clone(), BTreeSet::from([studio.clone()]))),
    ));
    let (database, acl, transport) = match authentication {
        harness::Authentication::DevToken => (
            DatabaseChoice::Kept(E2E_DATABASE),
            liberty_core::AclMode::Public,
            liberty_api::Transport::Plain,
        ),
        harness::Authentication::Session { .. } => (
            DatabaseChoice::Scratch,
            liberty_core::AclMode::Private,
            ca.loopback_transport()?,
        ),
    };
    harness::start(
        workspace_root,
        ServerSpec {
            suffixes: &suffixes,
            catalog: &catalog,
            features: E2E_PROJECT_FEATURES,
            // Documents for the lists and previews the read-only group
            // opens (an empty dataset leaves every list empty).
            documents: Some(&workspace_root.join(SEED_DOCUMENTS_PATH)),
            authentication,
            user: identity_user(&identity),
            cors,
            database,
            transport,
            acl,
        },
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::E2E_PROJECT_FEATURES;

    #[test]
    fn e2e_project_enables_all_studio_features() {
        for feature in [
            "contentReleases",
            "studioComments",
            "crossDatasetReferences",
            "scheduledPublishing",
            "sanityTasks",
            "singleDocRelease",
            "contentVariants",
        ] {
            assert!(
                E2E_PROJECT_FEATURES.contains(&feature),
                "missing e2e feature {feature}"
            );
        }
        assert_eq!(E2E_PROJECT_FEATURES.len(), 7);
    }
}
