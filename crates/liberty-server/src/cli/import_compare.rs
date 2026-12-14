//! Verify two raw content exports offline using temporary PostgreSQL storage.

use std::{io::Write as _, path::PathBuf};

use clap::Args;
use liberty_core::Limits;
use liberty_import::compare_import;

use crate::database::DatabaseConfig;

#[derive(Debug, Args)]
pub(crate) struct Config {
    /// Source raw content NDJSON file, excluding system and asset documents.
    #[arg(long)]
    source: PathBuf,
    /// Independent target NDJSON file covering the same raw content.
    #[arg(long)]
    target: PathBuf,
    #[command(flatten)]
    database: DatabaseConfig,
}

pub(crate) async fn run(input: Config) -> anyhow::Result<()> {
    let store = input.database.connect().await?;
    let documents =
        compare_import(&store, &input.source, &input.target, Limits::DEFAULT.import).await?;
    let noun = if documents == 1 {
        "document"
    } else {
        "documents"
    };
    writeln!(
        std::io::stdout().lock(),
        "Matched {documents} {noun} in the supplied files, ignoring only top-level _rev. Assets were not checked."
    )?;
    Ok(())
}
