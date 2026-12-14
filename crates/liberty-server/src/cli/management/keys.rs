//! `liberty key …`: the key-encryption keys that seal webhook secrets and
//! headers (decision `2026-12-18-key-registry-rewrap`), run through the
//! management pipeline as the local operator (`operator`):
//!
//! - `init`: writes a key file with one fresh key when the path has none,
//!   and registers its primary key as the instance's active key
//!   (`key.init`). Repeating it changes nothing; with another key active it
//!   refuses. Every front end with a key file does the same registration at
//!   start-up while no key is active, so only a new key file needs it.
//! - `rotate`: appends a fresh key to the key file and makes it the active
//!   key (`key.rotate`); the previous active key becomes retiring. When the
//!   file's primary is not active yet (an interrupted rotation), it
//!   activates that key instead of appending another.
//! - `list`: every registered key, its state and its sealed values.
//! - `rewrap`: re-wraps every value under a retiring key now, batch by
//!   batch (`key.rewrap`), instead of waiting for `liberty serve`'s
//!   worker; prints each value that does not open.
//! - `retire --confirm <key>`: retires a key once nothing is sealed with it.
//!
//! Prints tab-separated lines; key ids only, never key bytes.
//! Human review: secrets.

use std::io::Write as _;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Context as _;
use clap::{Args, Subcommand};
use liberty_core::KeyId;
use liberty_manage::instance::{KeyInit, KeyList, KeyRetire, KeyRewrap, KeyRotate, KeySummary};
use liberty_manage::secrets::{KeyError, KeyProvider as _, LocalKeyFile};
use liberty_manage::{Command as _, Confirm, Error};

use crate::cli::operator::{self, Operator};
use crate::database::DatabaseConfig;

/// `liberty key …`.
#[derive(Debug, Subcommand)]
pub(crate) enum KeyCommand {
    /// Write a key file when missing and register its key as active.
    Init(Box<KeyFileConfig>),
    /// Append a fresh key to the key file and make it the active key.
    Rotate(Box<KeyFileConfig>),
    /// List the registered keys, their states and sealed values.
    List(Box<DatabaseConfig>),
    /// Re-wrap every value under a retiring key now.
    Rewrap(Box<KeyFileConfig>),
    /// Retire a key nothing is sealed with any more.
    Retire(Box<RetireConfig>),
}

/// The key file a `liberty key` command writes or reads.
#[derive(Debug, Clone, Args)]
pub(crate) struct KeyFileConfig {
    /// The key file (the one `liberty serve` reads).
    #[arg(long, env = "LIBERTY_KEY_FILE")]
    key_file: PathBuf,
    /// The database.
    #[command(flatten)]
    database: DatabaseConfig,
}

/// Flags of `liberty key retire`.
#[derive(Debug, Clone, Args)]
pub(crate) struct RetireConfig {
    /// Type the key's id to retire it.
    #[arg(long)]
    confirm: KeyId,
    /// The database.
    #[command(flatten)]
    database: DatabaseConfig,
}

/// Runs `liberty key …`.
pub(crate) async fn run(command: KeyCommand) -> anyhow::Result<()> {
    match command {
        KeyCommand::Init(config) => init(&config).await,
        KeyCommand::Rotate(config) => rotate(&config).await,
        KeyCommand::List(database) => list(&database).await,
        KeyCommand::Rewrap(config) => rewrap(&config).await,
        KeyCommand::Retire(config) => retire(*config).await,
    }
}

async fn init(config: &KeyFileConfig) -> anyhow::Result<()> {
    let operator = Operator::new(&operator::connect(&config.database).await?)?;
    let keys = match LocalKeyFile::open(&config.key_file) {
        Ok(keys) => keys,
        Err(KeyError::Missing { .. }) => {
            LocalKeyFile::create(&config.key_file)
                .context("cannot create LIBERTY_KEY_FILE")?
                .0
        }
        Err(error) => return Err(error).context("LIBERTY_KEY_FILE"),
    };
    let key_id = keys.primary().clone();
    let done = operator
        .with_keys(Arc::new(keys))
        .apply(KeyInit { key_id }, None)
        .await?;
    let changed = if done.changed { "changed" } else { "unchanged" };
    writeln!(std::io::stdout().lock(), "{}\t-\t{changed}", done.active)
        .context("printing the registration")
}

async fn rotate(config: &KeyFileConfig) -> anyhow::Result<()> {
    let operator = Operator::new(&operator::connect(&config.database).await?)?;
    let current = LocalKeyFile::open(&config.key_file).context("LIBERTY_KEY_FILE")?;
    let resumed = active_key(&operator).await?.as_ref() != Some(current.primary());
    let keys = if resumed {
        // An interrupted rotation: the appended key was never activated.
        current
    } else {
        LocalKeyFile::append_key(&config.key_file)
            .context("cannot add a key to LIBERTY_KEY_FILE")?
            .0
    };
    let key_id = keys.primary().clone();
    activate(operator.with_keys(Arc::new(keys)), key_id)
        .await
        .context(
            "the key file's new primary key is not active yet: fix the cause and run \
         `liberty key rotate` again, which activates it",
        )
}

/// Makes the primary key of `operator`'s key file the active key and
/// prints the rotation.
async fn activate(operator: Operator, key_id: KeyId) -> anyhow::Result<()> {
    let done = operator.apply(KeyRotate { key_id }, None).await?;
    let previous = done.previous.as_ref().map_or("-", KeyId::as_str);
    let changed = if done.changed { "changed" } else { "unchanged" };
    writeln!(
        std::io::stdout().lock(),
        "{}\t{previous}\t{changed}",
        done.active
    )
    .context("printing the rotation")
}

async fn list(database: &DatabaseConfig) -> anyhow::Result<()> {
    let operator = Operator::new(&operator::connect(database).await?)?;
    let mut out = std::io::stdout().lock();
    for key in keys(&operator).await? {
        writeln!(
            out,
            "{}\t{}\t{}\t{}",
            key.key_id, key.state, key.sealed_values, key.state_changed_at
        )
        .context("printing the keys")?;
    }
    Ok(())
}

async fn rewrap(config: &KeyFileConfig) -> anyhow::Result<()> {
    let store = operator::connect(&config.database).await?;
    let keys = LocalKeyFile::open(&config.key_file).context("LIBERTY_KEY_FILE")?;
    let operator = Operator::new(&store)?.with_keys(Arc::new(keys));
    let (mut after, mut total, mut skipped) = (None, 0_u64, 0_usize);
    loop {
        let rewrap = KeyRewrap {
            after: after.clone(),
        };
        let batch = match operator.apply(rewrap, None).await {
            Ok(batch) => batch,
            Err(error) => match error.downcast_ref::<Error>() {
                // The pipeline's write quota: wait for its window.
                Some(Error::RateLimited { retry_after }) => {
                    tokio::time::sleep(*retry_after).await;
                    continue;
                }
                _ => return Err(error.context(format!("re-wrapped {total} values, then failed"))),
            },
        };
        let mut out = std::io::stdout().lock();
        for value in &batch.skipped {
            writeln!(
                out,
                "skipped\t{}\t{}\t{}",
                value.webhook, value.value, value.reason
            )
            .context("printing a skipped value")?;
        }
        total += batch.rewrapped;
        skipped += batch.skipped.len();
        if !batch.more {
            return writeln!(out, "rewrapped\t{total}\tskipped\t{skipped}")
                .context("printing the re-wrap");
        }
        after = batch.last;
    }
}

async fn retire(config: RetireConfig) -> anyhow::Result<()> {
    let store = operator::connect(&config.database).await?;
    let key_id = config.confirm;
    let confirm = Confirm::Typed(key_id.as_str().to_owned());
    operator::apply(
        &store,
        KeyRetire {
            key_id: key_id.clone(),
        },
        Some(confirm),
    )
    .await
    .with_context(|| format!("cannot retire key `{key_id}`"))?;
    writeln!(std::io::stdout().lock(), "{key_id}\tretired").context("printing the retirement")
}

/// The registered keys (`key.list`).
async fn keys(operator: &Operator) -> anyhow::Result<Vec<KeySummary>> {
    operator
        .apply(KeyList {}, None)
        .await
        .with_context(|| format!("cannot run {}", KeyList::ENTRY.name()))
}

/// The instance's active key, if any.
async fn active_key(operator: &Operator) -> anyhow::Result<Option<KeyId>> {
    Ok(keys(operator)
        .await?
        .into_iter()
        .find(|key| key.state == "active")
        .map(|key| key.key_id))
}
