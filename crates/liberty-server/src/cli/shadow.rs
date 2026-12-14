//! Shadow Mode CLI commands: offline rehearsal (`verify`) and live one-way
//! continuous mirror (`mirror`, `status`, `promote`).

mod mirror;

use std::{io::Write as _, path::PathBuf};

use clap::{Args, Subcommand};
use liberty_core::Limits;
use liberty_import::rehearse_shadow;

use crate::database::DatabaseConfig;

#[derive(Debug, Subcommand)]
pub(crate) enum Command {
    /// Compare a local replay with a final export. No source connection or persistent writes.
    Verify(Box<Verify>),
    /// Continuously mirror a remote Content Lake dataset into a read-only local replica.
    Mirror(Box<mirror::Mirror>),
    /// Inspect the mirror replication status of a target dataset.
    Status(Box<mirror::Status>),
    /// Promote a read-only mirror replica to a normal writable dataset.
    Promote(Box<mirror::Promote>),
}

#[derive(Debug, Args)]
pub(crate) struct Verify {
    /// Initial unfiltered document export as NDJSON.
    #[arg(long)]
    snapshot: PathBuf,
    /// Full-dataset listener NDJSON starting with welcome. Each record must
    /// include the SSE event name as its top-level `type` field.
    #[arg(long)]
    events: PathBuf,
    /// Independent final document export as NDJSON.
    #[arg(long)]
    compare: PathBuf,
    #[command(flatten)]
    database: DatabaseConfig,
}

pub(crate) async fn run(command: Command) -> anyhow::Result<()> {
    match command {
        Command::Verify(input) => run_verify(*input).await,
        Command::Mirror(input) => Box::pin(mirror::run_mirror_cli(*input)).await,
        Command::Status(input) => mirror::run_status_cli(*input).await,
        Command::Promote(input) => mirror::run_promote_cli(*input).await,
    }
}

async fn run_verify(input: Verify) -> anyhow::Result<()> {
    let store = input.database.connect().await?;
    let report = rehearse_shadow(
        &store,
        &input.snapshot,
        &input.events,
        &input.compare,
        Limits::DEFAULT.import,
    )
    .await?;
    writeln!(
        std::io::stdout().lock(),
        "Document replay matched the supplied export. {} documents, {} transactions, {} events. Asset bytes were not checked.",
        report.documents,
        report.transactions,
        report.events
    )?;
    Ok(())
}
