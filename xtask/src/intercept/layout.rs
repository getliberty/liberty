//! Where the interception harness keeps its files in the workspace.

use camino::{Utf8Path, Utf8PathBuf};

use crate::report::artifacts_dir;
use crate::workspace;

/// `<vendor>/intercept/`: the persisted CA, the Node DNS shim and the access log
/// (`vendor/`, or `$LIBERTY_VENDOR_DIR` when set).
pub fn intercept_dir() -> anyhow::Result<Utf8PathBuf> {
    Ok(workspace::vendor_dir(&workspace::root()?)?.join("intercept"))
}

/// The Studio e2e suite's artifacts (results, listings, logs) under cargo's
/// target directory, which writing the reports never wipes.
pub fn e2e_artifacts_dir() -> anyhow::Result<Utf8PathBuf> {
    let target = workspace::metadata(&workspace::root()?)?.target_directory;
    Ok(artifacts_dir(&target).join("studio-e2e"))
}

/// Where the Playwright overlay makes the JSON reporter write Studio e2e results.
pub fn e2e_results_path() -> anyhow::Result<Utf8PathBuf> {
    Ok(e2e_artifacts_dir()?.join("e2e-results.json"))
}

/// Where Playwright writes this checkout's per-test output (traces, videos,
/// `error-context.md`) instead of the shared checkout's `e2e/results`.
pub(super) fn e2e_output_dir() -> anyhow::Result<Utf8PathBuf> {
    Ok(e2e_artifacts_dir()?.join("results"))
}

/// The two kinds of Playwright session a checkout runs in the shared upstream
/// checkout. A discovery lists the cases outside the Studio e2e machine lock
/// (`cargo xtask tidy`, `fetch`, and a run before it takes the lock), so it
/// can overlap a run of the same checkout. Each kind owns its overlay, its
/// listing and its refused-hosts log: a discovery never rewrites a file that a
/// run in progress reads (its Playwright workers load the overlay as they
/// start, and the run reads its refused-hosts log when it ends).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum E2eSession {
    /// Lists the cases (`playwright test --list`): no browser, no proxy, no
    /// lock.
    Discovery,
    /// Runs the cases under the machine lock, with Chromium sent to the
    /// reverse proxy on `127.0.0.1:<proxy_port>`.
    Run {
        /// The port the run's reverse proxy listens on.
        proxy_port: u16,
    },
}

impl E2eSession {
    /// The file name of this checkout's overlay for the session, next to the
    /// upstream `playwright.config.ts`: `playwright.liberty.<checkout
    /// hash>.config.ts` for a run, `….discovery.config.ts` for a discovery.
    /// The upstream checkout under `vendor/` is shared by every checkout of
    /// the workspace, and each overlay names its checkout's proxy port and
    /// results file, so no checkout rewrites another's.
    pub fn overlay_file(self) -> anyhow::Result<String> {
        let checkout = workspace::checkout_hash(&workspace::root()?);
        let tag = self.tag().map_or_else(String::new, |tag| format!(".{tag}"));
        Ok(format!("playwright.liberty.{checkout}{tag}.config.ts"))
    }

    /// The log the Node DNS shim appends refused Sanity-owned hosts to, in
    /// `artifacts`.
    pub fn refused_log(self, artifacts: &Utf8Path) -> Utf8PathBuf {
        self.artifact(artifacts, "refused-hosts.log")
    }

    /// The JSON `playwright test --list` writes, in `artifacts`.
    pub fn listing(self, artifacts: &Utf8Path) -> Utf8PathBuf {
        self.artifact(artifacts, "list.json")
    }

    /// The output of `playwright test --list`, in `artifacts`.
    pub fn listing_log(self, artifacts: &Utf8Path) -> Utf8PathBuf {
        self.artifact(artifacts, "list.log")
    }

    /// The port the session's reverse proxy listens on; a discovery has none.
    pub fn proxy_port(self) -> Option<u16> {
        match self {
            Self::Discovery => None,
            Self::Run { proxy_port } => Some(proxy_port),
        }
    }

    /// `name` in `artifacts`, prefixed with the session's tag.
    fn artifact(self, artifacts: &Utf8Path, name: &str) -> Utf8PathBuf {
        match self.tag() {
            Some(tag) => artifacts.join(format!("{tag}-{name}")),
            None => artifacts.join(name),
        }
    }

    /// What tells the session's files apart; a run keeps the plain names.
    fn tag(self) -> Option<&'static str> {
        match self {
            Self::Discovery => Some("discovery"),
            Self::Run { .. } => None,
        }
    }
}
