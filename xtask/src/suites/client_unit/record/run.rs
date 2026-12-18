//! Recording: runs `@sanity/client`'s mocked tests once per pinned revision
//! and recorder version, with the recorder added, and keeps the NDJSON under
//! `target/` (derived from upstream, so never committed).

use std::time::Duration;

use anyhow::{Context as _, bail};
use camino::{Utf8Path, Utf8PathBuf};

use super::recorder::{self, CONFIG_FILE, OUTPUT_ENV};
use crate::fs::remove_if_present;
use crate::intercept::{Proxying, node_env};
use crate::suites::client_unit::vitest::{Ended, Vitest, artifacts};
use crate::suites::studio_e2e::Options;

/// The suite id, as in `conformance/upstream.toml`.
pub(in crate::suites::client_unit) const SUITE_ID: &str = "client-unit";

/// Upper bound for one recording (it takes about 7 s).
const RECORD_TIMEOUT: Duration = Duration::from_mins(5);

/// The recording of the checkout at `checkout` (pinned at `rev`), made now
/// unless one with the same revision and recorder exists.
pub(in crate::suites::client_unit) fn recording(
    checkout: &Utf8Path,
    rev: &str,
) -> anyhow::Result<Utf8PathBuf> {
    let dir = artifacts(SUITE_ID)?;
    let version = recorder::version();
    let path = dir.join(format!("requests-{rev}-{}.ndjson", &version[..12]));
    if path.is_file() {
        return Ok(path);
    }
    let partial = path.with_extension("partial");
    remove_if_present(&partial)?;
    let refused_log = dir.join("refused-hosts.log");
    std::fs::write(&refused_log, "").with_context(|| format!("resetting {refused_log}"))?;
    let log = dir.join("record.log");
    let mut env = node_env(Options::from_env()?.proxy_port, &refused_log, &[])?.vars;
    env.push((OUTPUT_ENV, partial.to_string()));
    let config = recorder::write(checkout)?;
    let vitest = Vitest {
        checkout,
        args: vec!["run".into(), "--config".into(), config.to_string()],
        env,
        // The proxy tests configure their own local proxy.
        proxying: Proxying::OwnOnly,
        log: log.clone(),
        timeout: RECORD_TIMEOUT,
    };
    match vitest.run()? {
        Ended::Passed => {}
        Ended::Failed(status) => bail!(
            "recording @sanity/client's mocked tests ({CONFIG_FILE}) exited with {status}: \
             an upstream test failed under the recorder; see {log}"
        ),
        Ended::TimedOut => {
            bail!("recording @sanity/client's mocked tests took over {RECORD_TIMEOUT:?}; see {log}")
        }
    }
    let refused = std::fs::read_to_string(&refused_log)
        .with_context(|| format!("reading the refused-hosts log {refused_log}"))?;
    if !refused.trim().is_empty() {
        bail!(
            "@sanity/client's mocked tests tried to reach Sanity-owned hosts, which the \
             interception harness refused: {}; see {log}",
            refused.split_whitespace().collect::<Vec<_>>().join(", ")
        );
    }
    anyhow::ensure!(
        partial.is_file(),
        "the recorder wrote no {partial}: no mocked test sent a request? see {log}"
    );
    std::fs::rename(&partial, &path).with_context(|| format!("renaming {partial} to {path}"))?;
    remove_stale(&dir, &path)?;
    Ok(path)
}

/// Removes the recordings of other revisions or recorder versions in `dir`.
fn remove_stale(dir: &Utf8Path, current: &Utf8Path) -> anyhow::Result<()> {
    for entry in dir
        .read_dir_utf8()
        .with_context(|| format!("listing {dir}"))?
    {
        let path = entry.with_context(|| format!("listing {dir}"))?.into_path();
        let recording = path
            .file_name()
            .is_some_and(|name| name.starts_with("requests-") && name.ends_with(".ndjson"));
        if recording && path != current {
            remove_if_present(&path)?;
        }
    }
    Ok(())
}
