//! The built Studio the suite runs against, as upstream CI runs it: `sanity
//! build` of `dev/studio-e2e-testing`, served by Playwright's `webServer`
//! with `CI=true` (`node --run start`, `sanity preview`). The Vite dev server
//! is not used: it pre-bundles npm plugins with their own copy of `sanity`,
//! whose second `SourceContext` crashes every document form.
//!
//! The build runs under the harness environment (the DNS shim keeps the CLI
//! off Sanity's network) and is kept while its [`BuildKey`] holds: the pinned
//! revision and the variables the Studio bakes in (the ones upstream's
//! `turbo.json` declares as its build inputs). Callers hold the per-repository
//! Studio e2e lock, since the build output lives in the shared checkout.

use std::time::{Duration, Instant};

use anyhow::Context as _;
use camino::Utf8Path;
use tokio::sync::watch;

use super::harness::{Harness, STUDIO_VARS};
use super::steps::{log_to, node_bin, run_step};

/// The Studio package inside the checkout.
const STUDIO_DIR: &str = "dev/studio-e2e-testing";

/// The stamp a finished build leaves in its output directory.
const STAMP: &str = ".liberty-build-key";

/// Upper bound for one `sanity build`.
const BUILD_TIMEOUT: Duration = Duration::from_mins(20);

/// What a build depends on: the pinned revision and [`STUDIO_VARS`] as the
/// harness sets them (unset ones are recorded as unset; [`Harness::apply`]
/// removes them from the build, so the parent environment cannot reach it).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct BuildKey(String);

impl BuildKey {
    pub(super) fn new(rev: &str, env: &[(&'static str, String)]) -> Self {
        let lines = STUDIO_VARS
            .iter()
            .map(|name| match env.iter().find(|(set, _)| set == name) {
                Some((_, value)) => format!("{name}={value}\n"),
                None => format!("{name} unset\n"),
            });
        Self(
            std::iter::once(format!("rev={rev}\n"))
                .chain(lines)
                .collect(),
        )
    }
}

/// Whether the build was reused or made, and how long making it took.
#[derive(Debug)]
pub(super) enum Built {
    Reused,
    Made(Duration),
}

impl std::fmt::Display for Built {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Reused => f.write_str("reused (same revision and Studio variables)"),
            Self::Made(took) => write!(f, "made in {:.1} s", took.as_secs_f64()),
        }
    }
}

/// Builds the Studio in `checkout` unless its output already carries `key`.
pub(super) async fn ensure(
    checkout: &Utf8Path,
    harness: &Harness,
    key: &BuildKey,
    log: &Utf8Path,
    interrupt: &mut watch::Receiver<bool>,
) -> anyhow::Result<Built> {
    let studio = checkout.join(STUDIO_DIR);
    let stamp = studio.join("dist").join(STAMP);
    if read_stamp(&stamp)?.as_ref() == Some(key) {
        return Ok(Built::Reused);
    }
    let started = Instant::now();
    let mut command = crate::process::child(node_bin(&studio, "sanity")?);
    harness.apply(&mut command);
    command.current_dir(&studio).args(["build", "--yes"]);
    log_to(&mut command, log)?;
    let what = "`sanity build` of the e2e Studio";
    run_step(command, BUILD_TIMEOUT, interrupt, what, log).await?;
    std::fs::write(&stamp, &key.0).with_context(|| format!("writing {stamp}"))?;
    Ok(Built::Made(started.elapsed()))
}

/// The key a previous build left, or `None` without one.
fn read_stamp(stamp: &Utf8Path) -> anyhow::Result<Option<BuildKey>> {
    match std::fs::read_to_string(stamp) {
        Ok(text) => Ok(Some(BuildKey(text))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("reading {stamp}")),
    }
}

#[cfg(test)]
mod tests {
    use super::BuildKey;

    #[test]
    fn the_key_covers_the_revision_and_every_baked_in_variable() {
        let env = vec![
            ("SANITY_E2E_PROJECT_ID", "e2eproj1".to_owned()),
            ("SANITY_E2E_DATASET", "e2e".to_owned()),
            ("NODE_OPTIONS", "--import x".to_owned()),
        ];
        let key = BuildKey::new("abc", &env);
        assert_eq!(
            key.0,
            "rev=abc\nSANITY_E2E_PROJECT_ID=e2eproj1\nSANITY_E2E_DATASET=e2e\n\
             SANITY_E2E_DATASET_CHROMIUM unset\nSANITY_E2E_DATASET_FIREFOX unset\n"
        );
        assert_ne!(key, BuildKey::new("abd", &env));
        let other_dataset = vec![("SANITY_E2E_DATASET", "e2e-2".to_owned())];
        assert_ne!(key, BuildKey::new("abc", &other_dataset));
    }
}
