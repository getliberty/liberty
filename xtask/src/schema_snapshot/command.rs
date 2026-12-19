//! Runs the store test `current_schema_snapshot_matches_migrations` in its
//! rewrite mode. Allowed during a merge (unlike `verify`): the recipe for a
//! conflicted `current.sql` is "take either side, run this, commit".

use std::io::Write as _;

use camino::Utf8Path;

use crate::process;

/// The command that regenerates the snapshot: the one spelling every message
/// and doc names (tidy `doc-commands` checks the docs against the CLI).
pub const COMMAND: &str = "cargo xtask schema-snapshot";

/// The snapshot, relative to the workspace root.
pub const SNAPSHOT: &str = "crates/liberty-store/schema/current.sql";

/// The store test that owns the snapshot.
const PACKAGE: &str = "liberty-store";
const BINARY: &str = "it";
const TEST: &str = "schema_snapshot::current::current_schema_snapshot_matches_migrations";

/// The variable that puts that test in rewrite mode (its own, never insta's:
/// other crates' insta snapshots must not rewrite this file).
const REWRITE_ENV: &str = "LIBERTY_BLESS_SCHEMA";

/// Arguments of `cargo xtask schema-snapshot`.
#[derive(Debug, clap::Args)]
pub struct Args {}

/// Regenerates `schema/current.sql` from a freshly migrated database.
pub fn run(_args: Args) -> anyhow::Result<()> {
    regenerate(&crate::workspace::root()?)
}

/// Regeneration during a merge must work even when unrelated crates cannot build.
pub fn regenerate(root: &Utf8Path) -> anyhow::Result<()> {
    Build::Store.regenerate(root)
}

/// Cargo unifies dependency features across selected packages. Reuse a
/// workspace test build only when verify already compiled that selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Build {
    Store,
    Workspace,
}

impl Build {
    fn targets(self) -> &'static [&'static str] {
        match self {
            Self::Store => &["-p", PACKAGE, "--test", BINARY],
            Self::Workspace => &["--workspace"],
        }
    }

    /// The filter narrows execution after Cargo has checked freshness.
    pub(crate) fn regenerate(self, root: &Utf8Path) -> anyhow::Result<()> {
        process::run(
            process::cargo(root)
                .args(["nextest", "run"])
                .args(self.targets())
                .args(["--no-tests", "fail", "-E"])
                .arg(format!("binary_id(={PACKAGE}::{BINARY}) & test(={TEST})"))
                .env(REWRITE_ENV, "1"),
        )?;
        writeln!(
            std::io::stdout(),
            "regenerated {SNAPSHOT}: review and commit it"
        )?;
        Ok(())
    }
}
