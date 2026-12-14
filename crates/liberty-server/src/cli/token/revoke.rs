//! `liberty token revoke --project <p> <id>`: deletes a token of one
//! project (`token.delete`; the id is its typed confirmation). Human
//! review: auth.
//!
//! - Success prints nothing on stdout and exits 0; the log line (stderr)
//!   says when requests stop being accepted.
//! - An id the project does not hold fails with exit 1 and the same
//!   message whether the id never existed, was already revoked, or belongs
//!   to another project: no cross-project existence oracle.
//! - An id that is not a token id is a usage error (exit 2, nothing on
//!   stdout) before the database is asked.
//! - Effect: the management API refuses it at once (it rereads every
//!   credential); each server's data plane stops accepting the token
//!   within the token cache's time to live (`AuthLimits::token_cache_ttl`; [`long_about`]
//!   prints its value in `--help`), the time a cached lookup is reused.
//!   A listen (or live) stream opened with it before then keeps running:
//!   streams are authenticated once, when they open (decision
//!   `2026-12-07-project-bound-tokens-and-strict-global-cors`); restart
//!   the server to cut them.

use clap::Args;
use liberty_core::{Limits, ProjectId, RobotId};
use liberty_manage::tokens::Delete;
use liberty_manage::{Confirm, Error};

use crate::cli::operator;
use crate::database::DatabaseConfig;

/// Flags of `liberty token revoke`.
#[derive(Debug, Clone, Args)]
pub(crate) struct RevokeConfig {
    /// The project the token belongs to.
    #[arg(long)]
    pub(crate) project: ProjectId,
    /// The token's id, as `liberty token list` shows it.
    pub(crate) id: RobotId,
    /// The database.
    #[command(flatten)]
    pub(crate) database: DatabaseConfig,
}

/// The `--help` text of `liberty token revoke`, with the cache's time to
/// live from its one home.
pub(super) fn long_about() -> String {
    format!(
        "Revoke (delete) a project token. The management API refuses it at once; \
         servers' data planes refuse it within {:?} (their token cache's time to \
         live); a listen stream opened with it before then keeps running until it \
         closes or the server restarts. An id the project does not hold fails, \
         whether it never existed or belongs to another project.",
        Limits::DEFAULT.auth.token_cache_ttl
    )
}

/// Runs `liberty token revoke`.
pub(super) async fn run(config: RevokeConfig) -> anyhow::Result<()> {
    let command = Delete {
        project: config.project.clone(),
        robot: config.id.clone(),
    };
    let confirm = Confirm::Typed(config.id.to_string());
    let store = operator::connect(&config.database).await?;
    match operator::apply(&store, command, Some(confirm)).await {
        Ok(()) => {
            tracing::info!(
                token_id = %config.id,
                project = %config.project,
                stops_within = ?Limits::DEFAULT.auth.token_cache_ttl,
                "project token revoked: servers refuse it once their cached lookup expires; \
                 listen streams opened with it keep running until they close"
            );
            Ok(())
        }
        // A missing token and a hidden or missing project answer alike: no
        // cross-project existence oracle.
        Err(error) if matches!(error.downcast_ref(), Some(Error::NotFound(_))) => anyhow::bail!(
            "no token {} in project {} (`liberty token list --project {}` lists its tokens)",
            config.id,
            config.project,
            config.project
        ),
        Err(error) => Err(error.context(format!(
            "cannot revoke token {} of project {}",
            config.id, config.project
        ))),
    }
}
