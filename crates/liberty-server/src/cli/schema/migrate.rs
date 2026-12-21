//! `liberty migrate`: applies the pending schema migrations, then exits.

use anyhow::Context as _;

use crate::database::DatabaseConfig;

/// Applies every pending migration of this binary's schema.
pub(crate) async fn run(config: DatabaseConfig) -> anyhow::Result<()> {
    let store = config.connect().await?;
    store.migrate().await.context("migration failed")?;
    tracing::info!("database schema is current");
    Ok(())
}
