//! `liberty token create --project <p> --role <r> --label <l>`: creates a
//! project token (`token.create`) and prints it once: stdout carries exactly the token and
//! a newline (log lines go to stderr, `main.rs`), so
//! `TOKEN=$(liberty token create …)` works. The token is never logged.
//! Only its digest is stored; a lost token cannot be shown again. It
//! authenticates on its project's host, or on the global host with its
//! project's `X-Sanity-Project-ID`. Human review: auth.

use std::io::Write as _;

use anyhow::Context as _;
use clap::Args;
use liberty_auth::Role;
use liberty_core::ProjectId;
use liberty_manage::tokens::Create;

use crate::cli::operator;
use crate::database::DatabaseConfig;

/// Flags of `liberty token create`.
#[derive(Debug, Clone, Args)]
pub(crate) struct CreateConfig {
    /// The project the token is valid in (it must exist).
    #[arg(long)]
    pub(crate) project: ProjectId,
    /// `administrator`, `editor` (writes) or `viewer` (reads).
    #[arg(long)]
    pub(crate) role: Role,
    /// What the token is for (shown as its user's name).
    #[arg(long)]
    pub(crate) label: String,
    /// The database.
    #[command(flatten)]
    pub(crate) database: DatabaseConfig,
}

/// Runs `liberty token create` (`token.create`).
pub(super) async fn run(config: CreateConfig) -> anyhow::Result<()> {
    let role = config.role.name();
    let command = Create::new(
        config.project.clone(),
        config.label,
        vec![role.to_owned()],
        None,
    );
    let store = operator::connect(&config.database).await?;
    let created = operator::apply(&store, command, None)
        .await
        .with_context(|| {
            format!(
                "cannot create a {role} token in project {} (does the project exist? \
                 `liberty seed --project {}` creates it)",
                config.project, config.project
            )
        })?;
    tracing::info!(
        token_id = %created.robot.id,
        project = %config.project,
        role,
        "project token created"
    );
    writeln!(std::io::stdout().lock(), "{}", created.token.expose()).context("printing the token")
}
