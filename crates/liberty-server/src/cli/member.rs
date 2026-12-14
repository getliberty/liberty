//! `liberty member add --project <project_id> (--user <user_id> | --email <email>) --role <role_name>`:
//! adds an account to a project, or sets a member's role (`member.add`);
//! `liberty member remove --project <project_id> --user <user_id> --confirm <user_id>`
//! removes a direct member (`member.remove`). Both run the management
//! pipeline as the local operator (`operator`): audited, and never leaving
//! a project without a direct administrator. Human review: auth.

use std::io::Write as _;

use anyhow::{Context as _, bail};
use clap::{Args, Subcommand};
use liberty_core::{ProjectId, UserId};
use liberty_manage::{Confirm, members};
use liberty_store::Store;

use crate::cli::operator;
use crate::database::DatabaseConfig;

/// `liberty member …`.
#[derive(Debug, Subcommand)]
pub(crate) enum MemberCommand {
    /// Add a user to a project, or set a member's role.
    Add(Box<AddMemberConfig>),
    /// Remove a direct member from a project.
    Remove(Box<RemoveMemberConfig>),
}

/// Flags of `liberty member add`.
#[derive(Debug, Clone, Args)]
pub(crate) struct AddMemberConfig {
    /// The project the user joins (must exist).
    #[arg(long)]
    pub(crate) project: ProjectId,
    /// User id (`public.users.user_id`); mutually exclusive with `--email`.
    #[arg(long, conflicts_with = "email", required_unless_present = "email")]
    pub(crate) user: Option<UserId>,
    /// User e-mail address (`public.users.email`); mutually exclusive with `--user`.
    #[arg(long, conflicts_with = "user", required_unless_present = "user")]
    pub(crate) email: Option<String>,
    /// Role name in `project` (e.g. `administrator`, `editor`, `developer`, `contributor`, `viewer`).
    #[arg(long)]
    pub(crate) role: String,
    /// The database.
    #[command(flatten)]
    pub(crate) database: DatabaseConfig,
}

/// Shared flags for removing a user membership (`liberty member remove`
/// and `liberty org remove`).
#[derive(Debug, Clone, Args)]
pub(crate) struct RemoveMemberArgs {
    /// The member's user id.
    #[arg(long)]
    pub(crate) user: UserId,
    /// Repeat the member's user id.
    #[arg(long, value_name = "USER")]
    pub(crate) confirm: UserId,
    /// The database.
    #[command(flatten)]
    pub(crate) database: DatabaseConfig,
}

/// Flags of `liberty member remove`.
#[derive(Debug, Clone, Args)]
pub(crate) struct RemoveMemberConfig {
    /// The project.
    #[arg(long)]
    pub(crate) project: ProjectId,
    /// Target user, confirmation and database.
    #[command(flatten)]
    pub(crate) member: RemoveMemberArgs,
}

/// Runs `liberty member …`.
pub(crate) async fn run(command: MemberCommand) -> anyhow::Result<()> {
    match command {
        MemberCommand::Add(config) => add(*config).await,
        MemberCommand::Remove(config) => remove(*config).await,
    }
}

async fn add(config: AddMemberConfig) -> anyhow::Result<()> {
    let store = operator::connect(&config.database).await?;
    let user = account(&store, config.user, config.email).await?;
    let project = config.project;
    let command = members::Add {
        project: project.clone(),
        user,
        role: config.role,
    };
    let member = operator::apply(&store, command, None).await?;
    writeln!(
        std::io::stdout().lock(),
        "{project}\t{}\t{}",
        member.user_id,
        member.role_name
    )
    .context("printing membership")
}

async fn remove(config: RemoveMemberConfig) -> anyhow::Result<()> {
    let store = operator::connect(&config.member.database).await?;
    let command = members::Remove {
        project: config.project,
        user: config.member.user,
    };
    let confirm = Confirm::Typed(config.member.confirm.to_string());
    operator::apply(&store, command, Some(confirm)).await
}

/// The account `user` names, or the one with e-mail address `email`.
async fn account(
    store: &Store,
    user: Option<UserId>,
    email: Option<String>,
) -> anyhow::Result<UserId> {
    match (user, email) {
        (Some(id), None) => Ok(id),
        (None, Some(email)) => {
            let trimmed = email.trim();
            let user = store
                .access()
                .users()
                .find_by_email(trimmed)
                .await
                .with_context(|| format!("cannot look up user by e-mail {trimmed:?}"))?
                .ok_or_else(|| anyhow::anyhow!("no user found with e-mail {trimmed:?}"))?;
            Ok(user.id)
        }
        _ => bail!("provide exactly one of --user or --email"),
    }
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use super::*;

    #[derive(Debug, Parser)]
    struct TestCli {
        #[command(subcommand)]
        command: MemberCommand,
    }

    #[test]
    fn member_add_requires_exactly_one_of_user_or_email() {
        let base = [
            "liberty",
            "add",
            "--project",
            "p1",
            "--role",
            "editor",
            "--database-url",
            "postgres://unused@127.0.0.1:1/x",
        ];
        assert!(TestCli::try_parse_from(base).is_err());

        let with_user = [
            base[0], base[1], base[2], base[3], base[4], base[5], base[6], base[7], "--user", "u1",
        ];
        assert!(TestCli::try_parse_from(with_user).is_ok());

        let with_email = [
            base[0],
            base[1],
            base[2],
            base[3],
            base[4],
            base[5],
            base[6],
            base[7],
            "--email",
            "alice@example.test",
        ];
        assert!(TestCli::try_parse_from(with_email).is_ok());

        let with_both = [
            base[0],
            base[1],
            base[2],
            base[3],
            base[4],
            base[5],
            base[6],
            base[7],
            "--user",
            "u1",
            "--email",
            "alice@example.test",
        ];
        assert!(TestCli::try_parse_from(with_both).is_err());
    }
}
