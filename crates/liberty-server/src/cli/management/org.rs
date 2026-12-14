//! `liberty org …`: organization lifecycle (`create`, `update`, `delete`)
//! and people's organization roles (`add`, `set-role`, `remove`, `list`), run
//! through the management pipeline as the local operator (`operator`).
//! Human review: auth, destructive delete.

use std::io::Write as _;

use anyhow::Context as _;
use clap::{Args, Subcommand};
use liberty_core::{OrganizationId, UserId};
use liberty_manage::{Confirm, org_members, organizations};

use crate::cli::member::RemoveMemberArgs;
use crate::cli::operator;
use crate::database::DatabaseConfig;

/// `liberty org …`.
#[derive(Debug, Subcommand)]
pub(crate) enum OrgCommand {
    /// Create a new organization and print its id.
    Create(Box<CreateConfig>),
    /// Rename an organization or change/clear its URL slug.
    Update(Box<UpdateConfig>),
    /// Delete an empty organization (never `default`).
    Delete(Box<DeleteConfig>),
    /// Add a user to an organization, or set a member's role.
    Add(Box<RoleConfig>),
    /// Change an organization member's role.
    SetRole(Box<RoleConfig>),
    /// Remove a member from an organization (their project memberships stay).
    Remove(Box<RemoveConfig>),
    /// List an organization's members and their roles.
    List(Box<ListConfig>),
}

/// Flags of `liberty org create`.
#[derive(Debug, Clone, Args)]
pub(crate) struct CreateConfig {
    /// The organization's display name (at most 80 characters).
    #[arg(long)]
    pub(crate) name: String,
    /// Optional URL slug (`[a-z0-9]`, single hyphens between segments).
    #[arg(long)]
    pub(crate) slug: Option<String>,
    /// The database.
    #[command(flatten)]
    pub(crate) database: DatabaseConfig,
}

/// Flags of `liberty org update`.
#[derive(Debug, Clone, Args)]
pub(crate) struct UpdateConfig {
    /// The organization to update.
    #[arg(long)]
    pub(crate) organization: OrganizationId,
    /// New display name.
    #[arg(long)]
    pub(crate) name: Option<String>,
    /// New URL slug.
    #[arg(long, conflicts_with = "clear_slug")]
    pub(crate) slug: Option<String>,
    /// Clear the organization's URL slug.
    #[arg(long)]
    pub(crate) clear_slug: bool,
    /// The database.
    #[command(flatten)]
    pub(crate) database: DatabaseConfig,
}

/// Flags of `liberty org delete`.
#[derive(Debug, Clone, Args)]
pub(crate) struct DeleteConfig {
    /// The organization to delete.
    #[arg(long)]
    pub(crate) organization: OrganizationId,
    /// Repeat the organization id to confirm deletion.
    #[arg(long, value_name = "ORGANIZATION")]
    pub(crate) confirm: OrganizationId,
    /// The database.
    #[command(flatten)]
    pub(crate) database: DatabaseConfig,
}

/// Flags of `liberty org add` and `liberty org set-role`.
#[derive(Debug, Clone, Args)]
pub(crate) struct RoleConfig {
    /// The organization (`default` on a new install).
    #[arg(long)]
    pub(crate) organization: OrganizationId,
    /// The user id (`public.users.user_id`).
    #[arg(long)]
    pub(crate) user: UserId,
    /// The organization role: `administrator` or `member`.
    #[arg(long)]
    pub(crate) role: String,
    /// The database.
    #[command(flatten)]
    pub(crate) database: DatabaseConfig,
}

/// Flags of `liberty org remove`.
#[derive(Debug, Clone, Args)]
pub(crate) struct RemoveConfig {
    /// The organization.
    #[arg(long)]
    pub(crate) organization: OrganizationId,
    /// Target user, confirmation and database.
    #[command(flatten)]
    pub(crate) member: RemoveMemberArgs,
}

/// Flags of `liberty org list`.
#[derive(Debug, Clone, Args)]
pub(crate) struct ListConfig {
    /// The organization.
    #[arg(long)]
    pub(crate) organization: OrganizationId,
    /// The database.
    #[command(flatten)]
    pub(crate) database: DatabaseConfig,
}

/// Runs `liberty org …`.
pub(crate) async fn run(command: OrgCommand) -> anyhow::Result<()> {
    match command {
        OrgCommand::Create(config) => create(*config).await,
        OrgCommand::Update(config) => update(*config).await,
        OrgCommand::Delete(config) => delete(*config).await,
        OrgCommand::Add(config) => {
            let RoleConfig {
                organization,
                user,
                role,
                database,
            } = *config;
            let command = org_members::Add {
                organization,
                user,
                role,
            };
            print(&[apply(&database, command, None).await?])
        }
        OrgCommand::SetRole(config) => {
            let RoleConfig {
                organization,
                user,
                role,
                database,
            } = *config;
            let command = org_members::SetRole {
                organization,
                user,
                role,
            };
            print(&[apply(&database, command, None).await?])
        }
        OrgCommand::Remove(config) => remove(*config).await,
        OrgCommand::List(config) => list(*config).await,
    }
}

async fn apply<C: liberty_manage::Handler>(
    database: &DatabaseConfig,
    command: C,
    confirm: Option<Confirm>,
) -> anyhow::Result<C::Output> {
    let store = operator::connect(database).await?;
    operator::apply(&store, command, confirm).await
}

async fn create(config: CreateConfig) -> anyhow::Result<()> {
    let command = organizations::Create {
        name: config.name,
        slug: config.slug,
    };
    let created = apply(&config.database, command, None).await?;
    writeln!(std::io::stdout().lock(), "{}", created.organization.id)
        .context("printing the organization id")
}

async fn update(config: UpdateConfig) -> anyhow::Result<()> {
    let slug = if config.clear_slug {
        Some(None)
    } else {
        config.slug.map(Some)
    };
    let command = organizations::Update {
        organization: config.organization,
        name: config.name,
        slug,
    };
    let updated = apply(&config.database, command, None).await?;
    writeln!(
        std::io::stdout().lock(),
        "{}\t{}\t{}",
        updated.id,
        updated.name,
        updated.slug.as_deref().unwrap_or("-")
    )
    .context("printing updated organization")
}

async fn delete(config: DeleteConfig) -> anyhow::Result<()> {
    let command = organizations::Delete {
        organization: config.organization,
    };
    let confirm = Confirm::Typed(config.confirm.to_string());
    apply(&config.database, command, Some(confirm)).await
}

async fn remove(config: RemoveConfig) -> anyhow::Result<()> {
    let command = org_members::Remove {
        organization: config.organization,
        user: config.member.user,
    };
    let confirm = Confirm::Typed(config.member.confirm.to_string());
    apply(&config.member.database, command, Some(confirm)).await
}

async fn list(config: ListConfig) -> anyhow::Result<()> {
    let store = operator::connect(&config.database).await?;
    let operator = operator::Operator::new(&store)?;
    let mut after = None;
    let mut members = Vec::new();
    loop {
        let page = operator
            .apply(
                org_members::List {
                    organization: config.organization.clone(),
                    after,
                    limit: None,
                },
                None,
            )
            .await?;
        let Some(last) = page.last() else {
            break;
        };
        after = Some(last.user_id.clone());
        members.extend(page.into_iter().map(|member| org_members::Summary {
            user_id: member.user_id,
            role_name: member.role_name,
        }));
    }
    print(&members)
}

/// One `<user>\t<role>` line per member on stdout.
fn print(members: &[org_members::Summary]) -> anyhow::Result<()> {
    let mut out = std::io::stdout().lock();
    for member in members {
        writeln!(out, "{}\t{}", member.user_id, member.role_name)
            .context("printing organization members")?;
    }
    Ok(())
}
