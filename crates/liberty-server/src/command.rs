//! The `liberty` command line's subcommands ([`Command`]) and
//! [`dispatch`]: which `cli` module runs each, and where it logs.

use std::process::ExitCode;

use anyhow::Context as _;
use clap::Subcommand;
use liberty_core::{DatabaseLimits, Limits};

use crate::cli::dataset::DatasetCommand;
use crate::cli::hooks::HookCommand;
use crate::cli::import::ImportConfig;
use crate::cli::index::IndexCommand;
use crate::cli::instance::{AdminCommand, AuditCommand};
use crate::cli::keys::KeyCommand;
use crate::cli::member::MemberCommand;
use crate::cli::org::OrgCommand;
use crate::cli::project::ProjectCommand;
use crate::cli::role::RoleCommand;
use crate::cli::sanity::{EnvArgs, SanityArgs};
use crate::cli::seed::SeedConfig;
use crate::cli::token::TokenCommand;
use crate::cli::user::UserCommand;
use crate::cli::{
    assets, console, dataset, hooks, import, import_compare, index, instance, keys, mcp, member,
    migrate, org, project, role, sanity, seed, serve, shadow, token, user,
};
use crate::config::{self, ServeConfig};
use crate::database::DatabaseConfig;
use crate::runtime::Threads;
use crate::telemetry::{LogGuard, Logging};

#[derive(Debug, Subcommand)]
pub(crate) enum Command {
    /// Run the API server (refuses a database with pending migrations).
    Serve(Box<ServeConfig>),
    /// Serve read-only MCP discovery over stdio or isolated HTTP.
    Mcp(Box<mcp::Config>),
    /// Serve the Console API behind a same-origin HTTPS proxy.
    Console(Box<console::Config>),
    /// Apply pending schema migrations, then exit.
    Migrate(DatabaseConfig),
    /// Manage optional indexes for the attributes queries filter and order by.
    #[command(subcommand)]
    Index(IndexCommand),
    /// Create a project and dataset when missing and import NDJSON documents
    /// into an empty dataset (or any, with `--replace`).
    Seed(Box<SeedConfig>),
    /// Import a `sanity dataset export` archive into a dataset (created when
    /// missing), keeping ids, timestamps and asset ids.
    Import(Box<ImportConfig>),
    /// Check an export offline for blockers and reconcile source documents and assets.
    ImportCheck(import::Check),
    /// Rehearse a one-way content mirror against local captures.
    #[command(subcommand)]
    Shadow(shadow::Command),
    /// Compare local raw content exports after import, ignoring only top-level _rev.
    ImportCompare(Box<import_compare::Config>),
    /// Manage asset downloads.
    #[command(subcommand)]
    Assets(assets::Command),
    /// Manage project tokens.
    #[command(subcommand)]
    Token(TokenCommand),
    /// Manage user accounts.
    #[command(subcommand)]
    User(UserCommand),
    /// Manage project memberships.
    #[command(subcommand)]
    Member(MemberCommand),
    /// Manage people's organization roles.
    #[command(subcommand)]
    Org(OrgCommand),
    /// Create projects.
    #[command(subcommand)]
    Project(ProjectCommand),
    /// Manage datasets (instant and time-travel forking).
    #[command(subcommand)]
    Dataset(DatasetCommand),
    /// Set up instance administration (`admin bootstrap`).
    #[command(subcommand)]
    Admin(AdminCommand),
    /// Prune the management audit log.
    #[command(subcommand)]
    Audit(AuditCommand),
    /// Manage the keys that seal webhook secrets (init, rotate, re-wrap, retire).
    #[command(subcommand)]
    Key(KeyCommand),
    /// Manage which networks webhooks may reach although they are not public.
    #[command(subcommand)]
    Hook(HookCommand),
    /// Manage per-project custom roles.
    #[command(subcommand)]
    Role(RoleCommand),
    /// Run the unmodified `@sanity/cli` against a Liberty install.
    Sanity(Box<SanityArgs>),
    /// Print POSIX shell exports (`eval "$(liberty env ...)"`) for `@sanity/cli`.
    Env(Box<EnvArgs>),
    /// Print a fresh dev login secret, for `LIBERTY_DEV_LOGIN_SECRET`.
    DevLoginSecret,
}

impl Command {
    /// The read pool the blocking threads are sized for (`runtime`).
    pub(crate) fn read_pool(&self) -> DatabaseLimits {
        match self {
            Self::Serve(config) => config.database.limits(),
            Self::Import(config) => config.database.limits(),
            _ => DatabaseLimits::DEFAULT,
        }
    }
}

/// Each command selects its logging destination before doing any work.
pub(crate) async fn dispatch(
    command: Command,
    logging: Logging,
    threads: Threads,
) -> anyhow::Result<ExitCode> {
    match command {
        // `serve` installs the subscriber once its export pipeline is built.
        Command::Serve(config) => Box::pin(serve::run(*config, logging, threads))
            .await
            .map(|()| ExitCode::SUCCESS),
        Command::Mcp(config) => run_mcp(logging, *config).await,
        Command::Console(config) => Box::pin(console::run(*config, logging))
            .await
            .map(|()| ExitCode::SUCCESS),
        Command::Migrate(config) => {
            let _lines = log_to_stdout(logging)?;
            migrate::run(config).await.map(|()| ExitCode::SUCCESS)
        }
        Command::Index(command) => run_operator(logging, index::run(command)).await,
        Command::Seed(config) => {
            let _lines = log_to_stdout(logging)?;
            seed::run(*config).await.map(|()| ExitCode::SUCCESS)
        }
        Command::Import(config) => import::run(*config, logging, threads).await,
        Command::ImportCheck(config) => {
            log_to_stderr(logging)?;
            config.run().await
        }
        Command::Shadow(command) => run_operator(logging, Box::pin(shadow::run(command))).await,
        Command::ImportCompare(config) => {
            run_operator(logging, Box::pin(import_compare::run(*config))).await
        }
        Command::Assets(command) => run_operator(logging, assets::run(command)).await,
        Command::Token(command) => run_operator(logging, token::run(command)).await,
        Command::User(command) => run_operator(logging, user::run(command)).await,
        Command::Member(command) => run_operator(logging, member::run(command)).await,
        Command::Org(command) => run_operator(logging, org::run(command)).await,
        Command::Project(command) => run_operator(logging, project::run(command)).await,
        Command::Dataset(command) => run_operator(logging, dataset::run(command)).await,
        Command::Admin(command) => run_operator(logging, instance::run_admin(command)).await,
        Command::Audit(command) => run_operator(logging, instance::run_audit(command)).await,
        Command::Key(command) => run_operator(logging, Box::pin(keys::run(command))).await,
        Command::Hook(command) => run_operator(logging, hooks::run(command)).await,
        Command::Role(command) => run_operator(logging, role::run(command)).await,
        Command::Sanity(args) => {
            log_to_stderr(logging)?;
            sanity::run_sanity(*args)
        }
        Command::Env(args) => {
            log_to_stderr(logging)?;
            sanity::run_env(*args).map(|()| ExitCode::SUCCESS)
        }
        Command::DevLoginSecret => {
            let _lines = log_to_stdout(logging)?;
            config::print_login_secret().map(|()| ExitCode::SUCCESS)
        }
    }
}

/// MCP keeps stdout for protocol messages: it logs through its own sink.
async fn run_mcp(logging: Logging, config: mcp::Config) -> anyhow::Result<ExitCode> {
    logging
        .install_mcp(Limits::DEFAULT.telemetry)
        .context("cannot install MCP logging")?;
    Box::pin(mcp::run(config)).await.map(|()| ExitCode::SUCCESS)
}

/// Operator commands print their result on stdout and fail on any error.
async fn run_operator(
    logging: Logging,
    task: impl Future<Output = anyhow::Result<()>>,
) -> anyhow::Result<ExitCode> {
    log_to_stderr(logging)?;
    task.await?;
    Ok(ExitCode::SUCCESS)
}

/// Installs `logging` on stderr so stdout stays pure for command output.
pub(crate) fn log_to_stderr(logging: Logging) -> anyhow::Result<()> {
    logging
        .install_on_stderr(Limits::DEFAULT.telemetry)
        .context("cannot install the log subscriber")
}

/// Installs `logging` without export; hold
/// the guard until the command ends.
fn log_to_stdout(logging: Logging) -> anyhow::Result<LogGuard> {
    logging
        .install(Vec::new(), None, Limits::DEFAULT.telemetry)
        .context("cannot install the log subscriber")
}
