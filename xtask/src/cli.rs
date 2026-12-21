//! The command line: [`Cli`] (clap) and its dispatch to the `run` function
//! of one module. In the library so tidy `doc-commands` can check the
//! commands that docs name against it.

use clap::{Parser, Subcommand};

use crate::{
    bench, console_schema, dev, devenv, expectations, fetch, fuzz, intercept, mutants, oracle,
    ready, runs, scaffold, schema_snapshot, serve, setup, testdb, tidy, upstream, verify,
    worktrees,
};

/// Liberty development tasks.
#[derive(Debug, Parser)]
#[command(name = "cargo xtask", version)]
pub struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Install the tools and upstream checkouts the ladder needs.
    Setup(setup::Args),
    /// Check local Console prerequisites without installing tools or starting services.
    Doctor(dev::doctor::Args),
    /// Download the pinned upstream suites (checksum-verified, idempotent).
    Fetch(fetch::Args),
    /// Run the verification ladder and write reports.
    Verify(verify::Args),
    /// Check repository hygiene rules.
    Tidy(tidy::Args),
    /// Mutation-test the critical modules; survivors are judged against a shrink-only baseline.
    Mutants(mutants::Args),
    /// The one gate before reporting or pushing (CI runs exactly this).
    Ready(ready::Args),
    /// List the verify runs of every checkout; `runs stop` stops this checkout's.
    Runs(runs::Args),
    /// Scaffold a crate, module or decision entry (tidy-clean).
    New(scaffold::Args),
    /// Run the local stack: services, dev database, server and dev Studio.
    Dev(dev::Args),
    /// Run the Liberty server locally.
    Serve(serve::Args),
    /// Print the dev environment (`DATABASE_URL`, listen address) as shell exports.
    Env(devenv::Args),
    /// This checkout's own test Postgres (start, env, remove).
    Testdb(testdb::Args),
    /// Remove merged, idle worktrees with their test Postgres and build output.
    Worktrees(worktrees::Args),
    /// Inspect and bump pinned upstream sources.
    Upstream(upstream::Args),
    /// Manage the per-suite expectation lists.
    Expectations(expectations::Args),
    /// Redirect unmodified upstream suites to Liberty.
    Intercept(intercept::Args),
    /// Run the benchmark reference drivers.
    Bench(bench::Args),
    /// Working state of the fuzz targets: `fuzz seed` writes their seed corpora.
    Fuzz(fuzz::Args),
    /// Generate or check the console's `OpenAPI` 3.1 contract.
    ConsoleSchema(console_schema::Args),
    /// Regenerate the store's `schema/current.sql` from a freshly migrated database.
    SchemaSnapshot(schema_snapshot::Args),
    /// Record the hosted API's answers to the probe table as normalized fixtures (owner-run).
    Oracle(oracle::Args),
}

impl Cli {
    /// Runs the parsed command.
    pub fn run(self) -> anyhow::Result<()> {
        crate::workspace::refuse_foreign_checkout()?;
        match self.command {
            Command::Setup(args) => setup::run(args),
            Command::Doctor(args) => dev::doctor::run(args),
            Command::Fetch(args) => fetch::run(args),
            Command::Verify(args) => verify::run(args),
            Command::Tidy(args) => tidy::run(args),
            Command::Mutants(args) => mutants::run(args),
            Command::Ready(args) => ready::run(args),
            Command::Runs(args) => runs::run(args),
            Command::New(args) => scaffold::run(args),
            Command::Dev(args) => dev::run(args),
            Command::Serve(args) => serve::run(args),
            Command::Env(args) => devenv::run(args),
            Command::Testdb(args) => testdb::run(args),
            Command::Worktrees(args) => worktrees::run(args),
            Command::Upstream(args) => upstream::run(args),
            Command::Expectations(args) => expectations::run(args),
            Command::Intercept(args) => intercept::run(args),
            Command::Bench(args) => bench::run(args),
            Command::Fuzz(args) => fuzz::run(args),
            Command::ConsoleSchema(args) => console_schema::run(args),
            Command::SchemaSnapshot(args) => schema_snapshot::run(args),
            Command::Oracle(args) => oracle::run(args),
        }
    }
}
