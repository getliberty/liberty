//! `liberty index create|list|drop`: the optional indexes of the documents
//! ([`DocumentIndex`]), each for what a project's queries filter or order
//! by. Building and dropping one blocks neither reads nor writes.

use std::io::Write as _;

use anyhow::Context as _;
use clap::{Args, Subcommand};
use liberty_store::DocumentIndex;

use crate::database::DatabaseConfig;

/// `liberty index …`.
#[derive(Debug, Subcommand)]
pub(crate) enum IndexCommand {
    /// Build an index; servers read it from their next start.
    Create(IndexConfig),
    /// Print the indexes, one per line.
    List(DatabaseConfig),
    /// Drop an index; queries that read it answer the same, slower.
    Drop(IndexConfig),
}

/// Which index, where.
#[derive(Debug, Clone, Args)]
pub(crate) struct IndexConfig {
    /// What it serves: an attribute path (`slug.current`) for `==`, `in`
    /// and `order()`, with `desc` to order newest or largest first
    /// (`"publishedAt desc"`), or `"references()"`.
    pub(crate) index: DocumentIndex,
    /// The database.
    #[command(flatten)]
    pub(crate) database: DatabaseConfig,
}

/// Runs `liberty index …`.
pub(crate) async fn run(command: IndexCommand) -> anyhow::Result<()> {
    let report = match command {
        IndexCommand::Create(IndexConfig { index, database }) => {
            let store = database.connect().await?;
            store
                .ensure_migrated()
                .await
                .context("the database schema is not current; run `liberty migrate`")?;
            let created = store
                .create_document_index(&index)
                .await
                .with_context(|| format!("cannot build {index}; run the command again"))?;
            if created {
                format!("created {index}\n")
            } else {
                format!("{index} exists already\n")
            }
        }
        IndexCommand::List(database) => {
            let indexes = database.connect().await?.document_indexes().await?;
            let mut lines = String::new();
            for index in indexes {
                lines.push_str(&index.to_string());
                lines.push('\n');
            }
            lines
        }
        IndexCommand::Drop(IndexConfig { index, database }) => {
            if database
                .connect()
                .await?
                .drop_document_index(&index)
                .await?
            {
                format!("dropped {index}\n")
            } else {
                format!("{index} does not exist\n")
            }
        }
    };
    std::io::stdout()
        .lock()
        .write_all(report.as_bytes())
        .context("cannot write to standard output")
}
