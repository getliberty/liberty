//! `liberty dataset fork`: forks a live dataset into a new writable dataset
//! in the same project as the local operator (`dataset.fork`), either instantly
//! from HEAD or from a historical timestamp or revision.

use std::io::Write as _;

use anyhow::Context as _;
use clap::{Args, Subcommand, ValueEnum};
use liberty_core::{DatasetName, ProjectId, Timestamp, TransactionId};
use liberty_manage::datasets::{Fork, Visibility};

use crate::cli::operator;
use crate::database::DatabaseConfig;

/// `liberty dataset …`.
#[derive(Debug, Subcommand)]
pub(crate) enum DatasetCommand {
    /// Fork a live dataset into a new writable dataset (instantly at HEAD or via time travel).
    Fork(Box<ForkConfig>),
}

/// Access mode override for `liberty dataset fork --acl-mode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum CliVisibility {
    /// Anyone reads published documents.
    Public,
    /// Only members and tokens with a read grant may read it.
    Private,
}

impl From<CliVisibility> for Visibility {
    fn from(value: CliVisibility) -> Self {
        match value {
            CliVisibility::Public => Self::Public,
            CliVisibility::Private => Self::Private,
        }
    }
}

/// Flags of `liberty dataset fork`.
#[derive(Debug, Clone, Args)]
pub(crate) struct ForkConfig {
    /// The project containing both source and target datasets.
    pub(crate) project: ProjectId,
    /// Existing live source dataset name.
    pub(crate) source: DatasetName,
    /// New target dataset name (must differ from source and be free).
    pub(crate) target: DatasetName,
    /// Access mode for the new dataset (inherits the source dataset's ACL mode when omitted).
    #[arg(long, value_enum)]
    pub(crate) acl_mode: Option<CliVisibility>,
    /// Optional description for the new dataset.
    #[arg(long)]
    pub(crate) description: Option<String>,
    /// Time-travel point: fork every document as of this UTC RFC 3339 timestamp.
    #[arg(long, value_name = "RFC3339", conflicts_with = "at_revision")]
    pub(crate) at_time: Option<Timestamp>,
    /// Time-travel point: fork every document as of this sequenced transaction id.
    #[arg(long, value_name = "TXN_ID", conflicts_with = "at_time")]
    pub(crate) at_revision: Option<TransactionId>,
    /// The database.
    #[command(flatten)]
    pub(crate) database: DatabaseConfig,
}

/// Runs `liberty dataset …`.
pub(crate) async fn run(command: DatasetCommand) -> anyhow::Result<()> {
    match command {
        DatasetCommand::Fork(config) => fork(*config).await,
    }
}

async fn fork(config: ForkConfig) -> anyhow::Result<()> {
    let store = operator::connect(&config.database).await?;
    let command = Fork {
        project: config.project,
        source: config.source,
        target: config.target,
        acl_mode: config.acl_mode.map(Into::into),
        description: config.description,
        at_time: config.at_time,
        at_revision: config.at_revision,
    };
    let forked = operator::apply(&store, command, None).await?;
    let mut stdout = std::io::stdout().lock();
    match forked.source_seq {
        Some(seq) => writeln!(
            stdout,
            "{}\t{}\tdocuments={}\tassets={}\tseq={}",
            forked.summary.name,
            forked.summary.acl_mode,
            forked.documents_copied,
            forked.assets_linked,
            seq,
        ),
        None => writeln!(
            stdout,
            "{}\t{}\tdocuments={}\tassets={}",
            forked.summary.name,
            forked.summary.acl_mode,
            forked.documents_copied,
            forked.assets_linked,
        ),
    }
    .context("printing forked dataset summary")
}

#[cfg(test)]
mod tests {
    use clap::Parser as _;

    use super::*;

    #[derive(Debug, clap::Parser)]
    struct Harness {
        #[command(subcommand)]
        cmd: DatasetCommand,
    }

    #[test]
    fn parses_head_and_time_travel_fork_flags() {
        let head = Harness::try_parse_from([
            "dataset",
            "fork",
            "--database-url",
            "postgres://u:p@127.0.0.1:5432/db",
            "p1",
            "production",
            "staging",
        ])
        .expect("head fork parses");
        let DatasetCommand::Fork(cfg) = head.cmd;
        assert_eq!(cfg.project.as_str(), "p1");
        assert_eq!(cfg.source.as_str(), "production");
        assert_eq!(cfg.target.as_str(), "staging");
        assert_eq!(cfg.acl_mode, None);
        assert_eq!(cfg.at_time, None);
        assert_eq!(cfg.at_revision, None);

        let rev = Harness::try_parse_from([
            "dataset",
            "fork",
            "--database-url",
            "postgres://u:p@127.0.0.1:5432/db",
            "p1",
            "production",
            "staging",
            "--acl-mode",
            "private",
            "--at-revision",
            "tx-42",
        ])
        .expect("revision fork parses");
        let DatasetCommand::Fork(cfg) = rev.cmd;
        assert_eq!(cfg.acl_mode, Some(CliVisibility::Private));
        assert_eq!(
            cfg.at_revision.as_ref().map(TransactionId::as_str),
            Some("tx-42")
        );

        let both = Harness::try_parse_from([
            "dataset",
            "fork",
            "--database-url",
            "postgres://u:p@127.0.0.1:5432/db",
            "p1",
            "production",
            "staging",
            "--at-time",
            "2026-12-20T00:00:00Z",
            "--at-revision",
            "tx-42",
        ]);
        assert!(both.is_err(), "at-time and at-revision must conflict");
    }
}
