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
use crate::suites::{self, RunContext, Suite};
use crate::upstream::SuiteLock;
use crate::workspace;

/// Arguments of `cargo xtask fetch`.
#[derive(Debug, clap::Args)]
pub struct Args {
    /// Only these suites, e.g. `groq-suite` (default: all of them).
    suites: Vec<String>,
}

/// The registered suites `ids` names, in ladder order; all when it names none.
fn selected(ids: &[String]) -> anyhow::Result<Vec<&'static dyn Suite>> {
    if let Some(unknown) = ids.iter().find(|id| suites::find(id).is_none()) {
        anyhow::bail!(
            "no upstream suite is called `{unknown}`; there are {}",
            suites::ids().join(", ")
        );
    }
    Ok(suites::suites()
        .filter(|suite| ids.is_empty() || ids.iter().any(|id| id == suite.id()))
        .collect())
}

pub fn run(Args { suites: ids }: Args) -> anyhow::Result<()> {
    let selected = selected(&ids)?;
    let root = workspace::root()?;
    let lock = SuiteLock::load(&root)?;
    lock.check_registered(&suites::ids())?;
    let ctx = RunContext::new(&root)?;
    let mut fetched = Vec::new();
    for suite in selected {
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
    let ids: Vec<_> = fetched.iter().map(|(suite, _)| suite.id()).collect();
    setup::suite_dependencies(&ctx, &workspace::vendor_dir(&root)?, &ids)?;
    for (suite, dir) in fetched {
        let id = suite.id();
        suite.discover(&ctx).with_context(|| {
            format!("`{id}` was fetched to {dir} but has no discoverable cases")
        })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Suite, selected};

    fn ids(names: &[&str]) -> anyhow::Result<Vec<&'static str>> {
        let names: Vec<String> = names.iter().map(ToString::to_string).collect();
        Ok(selected(&names)?.into_iter().map(Suite::id).collect())
    }

    #[test]
    fn no_name_selects_every_suite_and_names_select_only_themselves() {
        assert_eq!(ids(&[]).unwrap(), crate::suites::ids());
        assert_eq!(
            ids(&["image-url", "groq-suite"]).unwrap(),
            ["groq-suite", "image-url"]
        );
    }

    #[test]
    fn an_unknown_suite_is_an_error_that_lists_the_known_ones() {
        let error = ids(&["groq"]).unwrap_err().to_string();
        assert!(
            error.contains("`groq`") && error.contains("groq-suite"),
            "{error}"
        );
    }
}
