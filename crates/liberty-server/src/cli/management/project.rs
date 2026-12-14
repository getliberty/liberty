//! `liberty project create|update|delete`: manages projects as the local
//! operator (`project.create`, `project.update`, `project.delete`).
//! `create` prints the generated id on stdout (`PROJECT=$(liberty project
//! create …)`). Human review: auth, destructive delete.

use std::io::Write as _;

use anyhow::Context as _;
use clap::{Args, Subcommand};
use liberty_core::{ContentMcpPolicy, OrganizationId, ProjectId};
use liberty_manage::Confirm;
use liberty_manage::projects::{Create, Delete, SetContentPolicy, Update};

use crate::cli::operator;
use crate::database::DatabaseConfig;

/// `liberty project …`.
#[derive(Debug, Subcommand)]
pub(crate) enum ProjectCommand {
    /// Create a project in an organization and print its id.
    Create(Box<CreateConfig>),
    /// Rename a project.
    Update(Box<UpdateConfig>),
    /// Delete a project once its datasets have been deleted and purged.
    Delete(Box<DeleteConfig>),
    /// Set a project's Content MCP ceiling (`read`, `drafts`, or `publish`).
    ContentPolicy(Box<ContentPolicyConfig>),
}

/// Flags of `liberty project create`.
#[derive(Debug, Clone, Args)]
pub(crate) struct CreateConfig {
    /// The organization that owns the project (`default` on a new
    /// install).
    #[arg(long)]
    pub(crate) organization: OrganizationId,
    /// The project's display name (at most 80 characters).
    #[arg(long)]
    pub(crate) name: String,
    /// Start without Studio's development origin (`http://localhost:3333`,
    /// with credentials) among the project's CORS origins.
    #[arg(long)]
    pub(crate) no_default_cors_origin: bool,
    /// The database.
    #[command(flatten)]
    pub(crate) database: DatabaseConfig,
}

/// Flags of `liberty project update`.
#[derive(Debug, Clone, Args)]
pub(crate) struct UpdateConfig {
    /// The project to rename.
    #[arg(long)]
    pub(crate) project: ProjectId,
    /// The project's new display name (at most 80 characters).
    #[arg(long)]
    pub(crate) name: String,
    /// The database.
    #[command(flatten)]
    pub(crate) database: DatabaseConfig,
}

/// Flags of `liberty project delete`.
#[derive(Debug, Clone, Args)]
pub(crate) struct DeleteConfig {
    /// The project to delete.
    #[arg(long)]
    pub(crate) project: ProjectId,
    /// Repeat the project id to confirm deletion.
    #[arg(long, value_name = "PROJECT")]
    pub(crate) confirm: ProjectId,
    /// The database.
    #[command(flatten)]
    pub(crate) database: DatabaseConfig,
}

/// Flags of `liberty project content-policy`.
#[derive(Debug, Clone, Args)]
pub(crate) struct ContentPolicyConfig {
    /// The project to configure.
    #[arg(long)]
    pub(crate) project: ProjectId,
    /// Maximum Content MCP level (`read`, `drafts`, or `publish`).
    #[arg(long)]
    pub(crate) policy: ContentMcpPolicy,
    /// The database.
    #[command(flatten)]
    pub(crate) database: DatabaseConfig,
}

/// Runs `liberty project …`.
pub(crate) async fn run(command: ProjectCommand) -> anyhow::Result<()> {
    match command {
        ProjectCommand::Create(config) => create(*config).await,
        ProjectCommand::Update(config) => update(*config).await,
        ProjectCommand::Delete(config) => delete(*config).await,
        ProjectCommand::ContentPolicy(config) => set_content_policy(*config).await,
    }
}

async fn apply_project_change<C>(
    database: &DatabaseConfig,
    command: C,
    label: &'static str,
    show: impl FnOnce(&liberty_manage::projects::Summary) -> String,
) -> anyhow::Result<()>
where
    C: liberty_manage::Handler<Output = liberty_manage::projects::Summary>,
{
    let store = operator::connect(database).await?;
    let updated = operator::apply(&store, command, None).await?;
    writeln!(
        std::io::stdout().lock(),
        "{}\t{}",
        updated.id,
        show(&updated)
    )
    .context(label)
}

async fn set_content_policy(config: ContentPolicyConfig) -> anyhow::Result<()> {
    apply_project_change(
        &config.database,
        SetContentPolicy {
            project: config.project,
            policy: config.policy,
        },
        "printing updated content MCP policy",
        |updated| updated.content_mcp_policy.to_string(),
    )
    .await
}

async fn update(config: UpdateConfig) -> anyhow::Result<()> {
    apply_project_change(
        &config.database,
        Update {
            project: config.project,
            display_name: config.name,
        },
        "printing updated project",
        |updated| updated.display_name.clone(),
    )
    .await
}

async fn delete(config: DeleteConfig) -> anyhow::Result<()> {
    let command = Delete {
        project: config.project,
    };
    let confirm = Confirm::Typed(config.confirm.to_string());
    let store = operator::connect(&config.database).await?;
    operator::apply(&store, command, Some(confirm)).await
}

async fn create(config: CreateConfig) -> anyhow::Result<()> {
    let organization = config.organization;
    let command = Create {
        organization: organization.clone(),
        display_name: config.name,
        create_default_cors_origin: !config.no_default_cors_origin,
    };
    let store = operator::connect(&config.database).await?;
    let created = operator::apply(&store, command, None)
        .await
        .with_context(|| {
            format!("cannot create a project in organization {organization} (does it exist?)")
        })?;
    tracing::info!(
        project = %created.project.id,
        organization = %organization,
        "project created"
    );
    writeln!(std::io::stdout().lock(), "{}", created.project.id).context("printing the project id")
}
