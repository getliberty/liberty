//! Seeds the in-process harness database: the dev user account, projects with
//! configured features, memberships, datasets, and optional
//! NDJSON documents.

use std::fs::File;
use std::io::BufReader;

use anyhow::Context as _;
use camino::Utf8Path;
use liberty_core::{DatasetScope, ProjectId, UserId};
use liberty_manage::ProjectRole;
use liberty_store::{AccessError, DEFAULT_ORGANIZATION, NewProject, NewUser, Store, read_ndjson};

use super::server::ServerSpec;

/// Creates the harness user (with its role in the default organization,
/// if the run asks for one), every project of `spec.catalog` (with its
/// features and a membership for the harness user), and its
/// datasets, importing `documents` into each.
pub(super) async fn seed(store: &Store, spec: &ServerSpec<'_>) -> anyhow::Result<UserId> {
    let user = &spec.user;
    let hash = spec.authentication.password_hash().await?;
    let user_id = seed_user(
        store,
        user.id(),
        user.name(),
        user.email(),
        hash.as_ref().map(liberty_auth::PasswordHash::as_str),
    )
    .await?;
    if let Some(role) = spec.authentication.organization_role() {
        store
            .access()
            .organization_memberships()
            .upsert(&DEFAULT_ORGANIZATION, &user_id, role.name())
            .await
            .with_context(|| {
                format!(
                    "making harness user {user_id} {} of the default organization",
                    role.name()
                )
            })?;
    }
    let features: Vec<String> = spec.features.iter().map(|f| (*f).to_owned()).collect();
    for (project, datasets) in spec.catalog {
        let mut new_project =
            NewProject::in_default_organization(project.clone(), project.to_string());
        new_project.features.clone_from(&features);
        store
            .catalog()
            .upsert_project(&new_project)
            .await
            .with_context(|| format!("creating project {project}"))?;
        add_member(store, project, &user_id, spec.authentication.role()).await?;
        for dataset in datasets {
            let scope = DatasetScope {
                project: project.clone(),
                dataset: dataset.clone(),
            };
            store
                .catalog()
                .create_dataset(&scope, spec.acl, None, spec.user.id())
                .await
                .with_context(|| format!("creating dataset {project}.{dataset}"))?;
            if let Some(path) = spec.documents {
                import(store, &scope, path, spec.user.id()).await?;
            }
        }
    }
    Ok(user_id)
}

/// One additional user per participating role, with an independent identity.
pub(super) async fn add_peer(
    store: &Store,
    spec: &ServerSpec<'_>,
    role: ProjectRole,
) -> anyhow::Result<UserId> {
    let name = role.name();
    let id = seed_user(
        store,
        &format!("studio-{name}"),
        name,
        &format!("{name}@liberty.test"),
        None,
    )
    .await?;
    for project in spec.catalog.keys() {
        add_member(store, project, &id, role).await?;
    }
    Ok(id)
}

async fn add_member(
    store: &Store,
    project: &ProjectId,
    user: &UserId,
    role: ProjectRole,
) -> anyhow::Result<()> {
    store
        .access()
        .memberships()
        .upsert(project, user, role.name())
        .await
        .with_context(|| format!("adding harness user {user} to {project}"))?;
    Ok(())
}

/// Persists the user in `public.users` (idempotent if already present) and
/// returns its parsed [`UserId`].
async fn seed_user(
    store: &Store,
    id: &str,
    name: &str,
    email: &str,
    password_hash: Option<&str>,
) -> anyhow::Result<UserId> {
    let user_id: UserId = id
        .parse()
        .with_context(|| format!("invalid harness user id {id:?}"))?;
    match store
        .access()
        .users()
        .create(NewUser {
            id: &user_id,
            email,
            name,
            password_hash,
        })
        .await
    {
        Ok(_) | Err(AccessError::UserExists(_)) => Ok(user_id),
        Err(error) => Err(error).with_context(|| format!("creating harness user {id}")),
    }
}

/// Imports the NDJSON documents at `path` into `scope`, written by `user`.
async fn import(
    store: &Store,
    scope: &DatasetScope,
    path: &Utf8Path,
    user: &str,
) -> anyhow::Result<()> {
    let ds = store
        .dataset(scope)
        .await
        .with_context(|| format!("reading dataset {scope}"))?;
    let file = File::open(path).with_context(|| format!("opening {path}"))?;
    store
        .import(&ds, read_ndjson(BufReader::new(file)), user)
        .await
        .with_context(|| format!("importing {path} into {scope}"))?;
    Ok(())
}
