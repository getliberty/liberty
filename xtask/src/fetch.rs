//! `cargo xtask fetch`: downloads every registered upstream suite at its pin
//! in `conformance/upstream.toml` into the vendor directory, with the generic
//! fetcher of the pin's kind, installs the npm dependencies their test runners
//! need, then checks that every suite lists its cases. Idempotent: a checkout
//! whose cases can be discovered is kept. A release asset is verified against the checksum the
//! lock records (`cargo xtask upstream bump` records it); nothing is trusted
//! on first use.

use std::io::Write as _;

use anyhow::Context as _;

use crate::setup;
use crate::suites::{self, RunContext};
use crate::upstream::SuiteLock;
use crate::workspace;

/// Arguments of `cargo xtask fetch`.
#[derive(Debug, clap::Args)]
pub struct Args {}

pub fn run(Args {}: Args) -> anyhow::Result<()> {
    let root = workspace::root()?;
    let lock = SuiteLock::load(&root)?;
    lock.check_registered(&suites::ids())?;
    let ctx = RunContext::new(&root)?;
    let mut fetched = Vec::new();
    for suite in suites::suites() {
        let id = suite.id();
        let pin = lock.pin(id)?;
        let dir = ctx.checkout(id)?;
        if dir.exists() {
            match suite.discover(&ctx) {
                Ok(_) => continue,
                // A checkout that does not parse is fetched again, never used.
                Err(error) => writeln!(
                    std::io::stdout(),
                    "{id}: fetching again, {dir} is unusable: {error:#}"
                )?,
            }
        }
        let report = suites::fetch_checkout(suite, pin, &dir)
            .with_context(|| format!("fetching `{id}` at {}", pin.rev))?;
        for warning in &report.warnings {
            writeln!(std::io::stdout(), "{id}: {warning}")?;
        }
        fetched.push((suite, dir));
    }
    if fetched.is_empty() {
        return Ok(());
    }
    // Only once every checkout is there: the client suites are installed with
    // the pnpm the Studio checkout names.
    setup::suite_dependencies(&ctx, &workspace::vendor_dir(&root)?)?;
    for (suite, dir) in fetched {
        let id = suite.id();
        suite.discover(&ctx).with_context(|| {
            format!("`{id}` was fetched to {dir} but has no discoverable cases")
        })?;
    }
    Ok(())
}
