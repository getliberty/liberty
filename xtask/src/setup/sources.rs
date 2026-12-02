//! Fetching every upstream suite pinned in `conformance/upstream.toml`.
//! The lock is only read: a checksum is recorded by `cargo xtask upstream
//! bump`, never learned here on first fetch.

use anyhow::Context as _;
use camino::{Utf8Path, Utf8PathBuf};

use super::command::Step;
use crate::suites;
use crate::upstream::{SuiteLock, checkout_dir};

/// A fetched suite: its setup result and what the fetch asked to report.
pub(super) struct SourceStep {
    pub(super) id: &'static str,
    pub(super) step: Step,
    pub(super) warnings: Vec<String>,
}

/// `vendor/.setup/<id>.rev`: records the revision setup last fetched.
fn marker(vendor: &Utf8Path, id: &str) -> Utf8PathBuf {
    vendor.join(".setup").join(format!("{id}.rev"))
}

/// The revision recorded in the marker at `path`; empty when there is none yet.
pub(super) fn recorded_rev(path: &Utf8Path) -> anyhow::Result<String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(text.trim().to_owned()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(error) => Err(error).with_context(|| format!("reading {path}")),
    }
}

/// Fetches every registered suite whose pinned revision is not fetched yet.
pub(super) fn ensure(root: &Utf8Path, vendor: &Utf8Path) -> anyhow::Result<Vec<SourceStep>> {
    let lock = SuiteLock::load(root)?;
    lock.check_registered(&suites::ids())?;
    let mut steps = Vec::new();
    for suite in suites::suites() {
        let id = suite.id();
        let pin = lock.pin(id)?;
        let dir = checkout_dir(vendor, id, &pin.rev);
        let marker = marker(vendor, id);
        if dir.is_dir() && recorded_rev(&marker)? == pin.rev.as_str() {
            steps.push(SourceStep {
                id,
                step: Step::Satisfied,
                warnings: Vec::new(),
            });
            continue;
        }

        let report = suites::fetch_checkout(suite, pin, &dir)
            .with_context(|| format!("fetching {id} {}", pin.rev))?;
        if let Some(parent) = marker.parent() {
            std::fs::create_dir_all(parent).with_context(|| format!("creating {parent}"))?;
        }
        std::fs::write(&marker, format!("{}\n", pin.rev))
            .with_context(|| format!("writing {marker}"))?;
        steps.push(SourceStep {
            id,
            step: Step::Done,
            warnings: report.warnings,
        });
    }
    Ok(steps)
}
