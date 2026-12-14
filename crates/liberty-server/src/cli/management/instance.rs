//! Instance administration on the operator host, through the management
//! pipeline as the local operator (`operator`):
//! - `liberty admin bootstrap --user <id> [--organization <o>]`: the
//!   first instance administrator, made an administrator of an organization
//!   (`admin.bootstrap`); prints `<user>\t<organization>\t<changed|unchanged>`.
//! - `liberty audit prune --retention-days <n> (--dry-run | --confirm
//!   instance)`: deletes audit rows older than the retention, one bounded
//!   batch per call (`audit.prune`), until none remain; prints the cutoff
//!   and the rows deleted. A dry run prints the planned audit row, with
//!   how many rows would go.
//!
//! Human review: auth, data deletion.

use std::io::Write as _;
use std::sync::Arc;

use anyhow::Context as _;
use clap::{Args, Subcommand};
use liberty_core::{OrganizationId, UserId};
use liberty_manage::instance::{AdminBootstrap, AuditPrune, Metrics};
use liberty_manage::{Confirm, Error, Mode, Outcome};

use crate::cli::operator::{self, Operator};
use crate::database::DatabaseConfig;
use crate::metrics_reader::SystemMetricsReader;

/// `liberty admin …`.
#[derive(Debug, Subcommand)]
pub(crate) enum AdminCommand {
    /// Make an existing account the first instance administrator and an
    /// organization administrator (once; repeating it changes nothing).
    Bootstrap(Box<BootstrapConfig>),
    /// Print a point-in-time JSON snapshot of host, pool, and queue metrics.
    Metrics(Box<DatabaseConfig>),
}

/// Flags of `liberty admin bootstrap`.
#[derive(Debug, Clone, Args)]
pub(crate) struct BootstrapConfig {
    /// The account's user id (`liberty user create` prints it).
    #[arg(long)]
    pub(crate) user: UserId,
    /// The organization it administers (default: `default`, every
    /// install's).
    #[arg(long)]
    pub(crate) organization: Option<OrganizationId>,
    /// The database.
    #[command(flatten)]
    pub(crate) database: DatabaseConfig,
}

/// `liberty audit …`.
#[derive(Debug, Subcommand)]
pub(crate) enum AuditCommand {
    /// Delete audit rows older than a retention, in bounded batches.
    Prune(Box<PruneConfig>),
}

/// Flags of `liberty audit prune`.
#[derive(Debug, Clone, Args)]
pub(crate) struct PruneConfig {
    /// Days of audit rows to keep (at least 90), counted back from today
    /// (UTC).
    #[arg(long)]
    pub(crate) retention_days: u16,
    /// Report what would be deleted; delete nothing.
    #[arg(long, conflicts_with = "confirm")]
    pub(crate) dry_run: bool,
    /// Type `instance` (the audit log is the instance's) to delete.
    #[arg(long, required_unless_present = "dry_run")]
    pub(crate) confirm: Option<String>,
    /// The database.
    #[command(flatten)]
    pub(crate) database: DatabaseConfig,
}

/// Runs `liberty admin …`.
pub(crate) async fn run_admin(command: AdminCommand) -> anyhow::Result<()> {
    match command {
        AdminCommand::Bootstrap(config) => run_bootstrap(*config).await,
        AdminCommand::Metrics(database) => run_metrics(*database).await,
    }
}

async fn run_bootstrap(config: BootstrapConfig) -> anyhow::Result<()> {
    let store = operator::connect(&config.database).await?;
    let command = AdminBootstrap {
        user: config.user,
        organization: config.organization,
    };
    let done = operator::apply(&store, command, None)
        .await
        .context("cannot bootstrap the instance")?;
    let changed = if done.changed { "changed" } else { "unchanged" };
    writeln!(
        std::io::stdout().lock(),
        "{}\t{}\t{changed}",
        done.user_id,
        done.organization_id
    )
    .context("printing the bootstrap")
}

async fn run_metrics(database: DatabaseConfig) -> anyhow::Result<()> {
    let store = operator::connect(&database).await?;
    let metrics = Arc::new(SystemMetricsReader::new(store.clone()));
    let snapshot = Operator::new(&store)?
        .with_metrics(metrics)
        .apply(Metrics {}, None)
        .await
        .context("cannot read runtime metrics")?;
    let json = serde_json::to_string_pretty(&snapshot).context("encoding runtime metrics")?;
    writeln!(std::io::stdout().lock(), "{json}").context("printing runtime metrics")
}

/// Runs `liberty audit …`.
pub(crate) async fn run_audit(command: AuditCommand) -> anyhow::Result<()> {
    let AuditCommand::Prune(config) = command;
    let store = operator::connect(&config.database).await?;
    let operator = Operator::new(&store)?;
    let retention_days = config.retention_days;
    let Some(confirm) = config.confirm.filter(|_| !config.dry_run) else {
        let planned = operator
            .run(AuditPrune { retention_days }, Mode::DryRun, None)
            .await?;
        let Outcome::WouldApply(event) = planned else {
            anyhow::bail!("audit.prune ran instead of planning");
        };
        let event = serde_json::to_string(&event).context("encoding the planned audit row")?;
        return writeln!(std::io::stdout().lock(), "{event}").context("printing the planned prune");
    };
    let confirm = Confirm::Typed(confirm);
    let mut total = 0_u64;
    loop {
        let batch = match operator
            .apply(AuditPrune { retention_days }, Some(&confirm))
            .await
        {
            Ok(batch) => batch,
            Err(error) => match error.downcast_ref::<Error>() {
                // The pipeline's destructive quota: wait for its window.
                Some(Error::RateLimited { retry_after }) => {
                    tokio::time::sleep(*retry_after).await;
                    continue;
                }
                _ => return Err(error.context(format!("pruned {total} audit rows, then failed"))),
            },
        };
        total += batch.pruned;
        if !batch.more {
            return writeln!(std::io::stdout().lock(), "{}\t{total}", batch.before)
                .context("printing the prune");
        }
    }
}
