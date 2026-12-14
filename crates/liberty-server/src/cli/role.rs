//! `liberty role set`: creates or replaces a custom per-project role in
//! `public.roles` after validating its name, decoding its grants JSON, and
//! compiling every GROQ grant filter through `CompiledGrants::compile` before
//! touching PostgreSQL. Human review: grants.

use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, bail};
use clap::{Args, Subcommand};
use liberty_auth::{CompiledGrants, GrantSpec, RoleDefinition, RoleName, builtin_role_names};
use liberty_core::ProjectId;
use liberty_store::{NewRole, decode_stored_grants, encode_stored_grants};

use crate::database::DatabaseConfig;

/// `liberty role …`.
#[derive(Debug, Subcommand)]
pub(crate) enum RoleCommand {
    /// Create or update a custom role in a project.
    Set(Box<RoleSetConfig>),
}

/// Flags of `liberty role set`.
#[derive(Debug, Clone, Args)]
pub(crate) struct RoleSetConfig {
    /// The project the role belongs to (it must exist).
    #[arg(long)]
    pub(crate) project: ProjectId,
    /// Custom role name (ASCII letters, digits, '-' or '_'; built-in roles cannot be overwritten).
    #[arg(long)]
    pub(crate) name: RoleName,
    /// Human-readable title for the role.
    #[arg(long)]
    pub(crate) title: String,
    /// Optional description for the role.
    #[arg(long, default_value = "")]
    pub(crate) description: String,
    /// Path to a JSON array of grants (`[{filter, permissions}]`), or `-` for stdin.
    #[arg(long, conflicts_with = "grants", required_unless_present = "grants")]
    pub(crate) grants_file: Option<PathBuf>,
    /// Inline JSON array of grants (`[{filter, permissions}]`).
    #[arg(
        long,
        conflicts_with = "grants_file",
        required_unless_present = "grants_file"
    )]
    pub(crate) grants: Option<String>,
    /// The database.
    #[command(flatten)]
    pub(crate) database: DatabaseConfig,
}

/// Runs `liberty role …`.
pub(crate) async fn run(command: RoleCommand) -> anyhow::Result<()> {
    match command {
        RoleCommand::Set(config) => run_set(*config).await,
    }
}

async fn run_set(config: RoleSetConfig) -> anyhow::Result<()> {
    if builtin_role_names().contains(&config.name.as_str()) {
        bail!(
            "cannot overwrite built-in role {:?}: built-in roles ({}) are immutable",
            config.name.as_str(),
            builtin_role_names().join(", ")
        );
    }
    let raw_grants = load_grants_json(config.grants.as_deref(), config.grants_file.as_deref())?;
    let (compiled, canonical_json) =
        validate_and_compile(&config.name, &config.title, &raw_grants)?;

    let store = config.database.connect().await?;
    let stored = store
        .access()
        .roles()
        .upsert_custom(NewRole {
            project: &config.project,
            name: config.name.as_str(),
            title: &config.title,
            description: &config.description,
            grants_json: &canonical_json,
        })
        .await
        .with_context(|| {
            format!(
                "cannot set role {:?} in project {} (does the project exist?)",
                config.name.as_str(),
                config.project
            )
        })?;
    tracing::info!(
        project = %stored.project,
        role = %stored.name,
        grants = compiled.grant_count(),
        "custom role saved"
    );
    writeln!(
        std::io::stdout().lock(),
        "role {} set in project {} ({} grant(s))",
        stored.name,
        stored.project,
        compiled.grant_count()
    )
    .context("printing role confirmation")
}

fn load_grants_json(inline: Option<&str>, file: Option<&Path>) -> anyhow::Result<String> {
    if let Some(raw) = inline {
        return Ok(raw.to_owned());
    }
    let path = file.context("either --grants or --grants-file is required")?;
    if path == Path::new("-") {
        let mut buf = String::new();
        std::io::stdin()
            .read_to_string(&mut buf)
            .context("reading grants JSON from stdin")?;
        return Ok(buf);
    }
    std::fs::read_to_string(path).with_context(|| format!("reading grants file {}", path.display()))
}

fn validate_and_compile(
    name: &RoleName,
    title: &str,
    raw_grants: &str,
) -> anyhow::Result<(CompiledGrants, String)> {
    let stored_grants = decode_stored_grants("roles.grants", raw_grants).context(
        "invalid grants JSON: expected an array of {\"filter\": ..., \"permissions\": [...]}",
    )?;
    let specs = stored_grants
        .iter()
        .map(GrantSpec::from_stored)
        .collect::<Result<Vec<_>, _>>()
        .context("invalid grant permission")?;
    let definition = RoleDefinition {
        name: name.clone(),
        title: title.to_owned(),
        grants: specs,
    };
    let compiled = CompiledGrants::compile(&definition)
        .with_context(|| format!("invalid GROQ grant filter in role {:?}", name.as_str()))?;
    let canonical = encode_stored_grants(&definition.to_stored_grants())
        .context("encoding canonical grants JSON")?;
    Ok((compiled, canonical))
}

#[cfg(test)]
mod tests {
    use liberty_auth::RoleName;

    use super::validate_and_compile;

    #[test]
    fn validates_and_compiles_custom_role_grants() {
        let name: RoleName = "reviewer".parse().unwrap();
        let raw = r#"[{"filter":"_type == \"article\" && author._ref == $identity","permissions":["read","update"]}]"#;
        let (compiled, canonical) = validate_and_compile(&name, "Reviewer", raw).unwrap();
        assert_eq!(compiled.grant_count(), 1);
        assert!(canonical.contains(r#""permissions":["read","update"]"#));
    }

    #[test]
    fn rejects_invalid_filter_and_unknown_permission() {
        let name: RoleName = "reviewer".parse().unwrap();
        let bad_filter = r#"[{"filter":"_type ==","permissions":["read"]}]"#;
        let err = validate_and_compile(&name, "Reviewer", bad_filter).unwrap_err();
        assert!(
            format!("{err:#}").contains("invalid GROQ grant filter"),
            "{err:#}"
        );

        let bad_perm = r#"[{"filter":"_id in path(\"**\")","permissions":["superadmin"]}]"#;
        let err = validate_and_compile(&name, "Reviewer", bad_perm).unwrap_err();
        assert!(format!("{err:#}").contains("unknown permission"), "{err:#}");
    }
}
