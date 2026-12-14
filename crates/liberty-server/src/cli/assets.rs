//! Operator commands for asset downloads, using the same database credentials
//! as `seed`. Changing access affects every file and image in a dataset.
//! Human review: access control and cache lifetime.

use std::io::Write as _;

use anyhow::{Context as _, ensure};
use clap::{Args, Subcommand};
use liberty_core::{DatasetName, DatasetScope, ProjectId};
use liberty_store::AssetAccess;

use crate::database::DatabaseConfig;

#[derive(Debug, Subcommand)]
pub(crate) enum Command {
    /// Print the current asset download policy of an existing dataset.
    ///
    /// Document ACLs are separate. Public allows anyone with the URL.
    /// Private requires a project bearer token, regardless of document grants.
    Access(Box<Access>),
}

#[derive(Debug, Args)]
pub(crate) struct Access {
    /// Project containing the dataset.
    #[arg(long)]
    project: ProjectId,
    /// Existing dataset whose downloads to manage.
    #[arg(long)]
    dataset: DatasetName,
    /// Change the policy before reading it (public or private). Stop serving
    /// first and purge shared caches. Already public copies cannot be recalled.
    #[arg(long)]
    set: Option<AssetAccess>,
    #[command(flatten)]
    database: DatabaseConfig,
}

pub(crate) async fn run(command: Command) -> anyhow::Result<()> {
    let Command::Access(config) = command;
    let Access {
        project,
        dataset,
        set,
        database,
    } = *config;
    let scope = DatasetScope { project, dataset };
    let store = database.connect().await?;
    let catalog = store.catalog();
    if let Some(requested) = set {
        catalog
            .set_asset_access(&scope, requested)
            .await
            .with_context(|| format!("cannot set asset access for {scope}"))?;
    }
    let current = catalog
        .asset_access(&scope)
        .await
        .with_context(|| format!("cannot read asset access for {scope}"))?;
    if let Some(requested) = set {
        ensure!(
            current == requested,
            "asset access for {scope} changed concurrently to {current}, expected {requested}"
        );
    }
    writeln!(std::io::stdout().lock(), "{current}").context("printing asset access")
}
