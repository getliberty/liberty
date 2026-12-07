//! Dataset creation, ACL updates and tombstones.

use super::row::{StoredDataset, insert_dataset_row};
use liberty_core::{AclMode, DatasetScope, ProjectId};
use sqlx::PgConnection;

use crate::catalog::{DatasetRow, EmbeddingsInput};
use crate::error::StoreError;
use crate::manage::scope::{ManageCatalog, TenantScope};

impl ManageCatalog {
    /// Creates a dataset, with its embeddings settings when `embeddings`
    /// enables them (`status = 'ready'`); [`StoreError::DatasetExists`]
    /// when a live one has the name, [`StoreError::ProjectNotFound`] when
    /// the project is missing, gone or outside the scope. A refusal rolls
    /// back only this statement (a savepoint): `conn`'s transaction stays
    /// usable.
    pub async fn create_dataset(
        conn: &mut PgConnection,
        scope: &TenantScope,
        new: &NewDataset<'_>,
    ) -> Result<DatasetRow, StoreError> {
        Self::create_dataset_in(conn, &scope.project_ids() as &[&str], new).await
    }

    /// [`create_dataset`](Self::create_dataset) among `projects`: also the
    /// data plane's [`Catalog::create_dataset`](crate::Catalog::create_dataset).
    pub(crate) async fn create_dataset_in(
        conn: &mut PgConnection,
        projects: &[&str],
        new: &NewDataset<'_>,
    ) -> Result<DatasetRow, StoreError> {
        let NewDataset {
            dataset,
            acl,
            description,
            embeddings,
            created_by,
        } = *new;
        let (dataset_id, row) = insert_dataset_row(
            conn,
            projects,
            dataset,
            acl,
            "public",
            description,
            created_by,
        )
        .await?;
        if let EmbeddingsInput::Enabled { projection } = embeddings {
            // Scoped like every statement here, though the row is the one
            // just created under the same scope.
            sqlx::query!(
                "INSERT INTO public.dataset_embeddings (dataset_id, enabled, projection, status)
                 SELECT d.dataset_id, true, $3, 'ready' FROM public.live_datasets d
                 WHERE d.project_id = ANY($1) AND d.dataset_id = $2",
                projects as &[&str],
                dataset_id,
                projection,
            )
            .execute(&mut *conn)
            .await?;
        }
        Ok(row)
    }

    /// Changes a live dataset's ACL mode and description, each only when
    /// `change` names it; [`StoreError::DatasetNotFound`] when it is
    /// missing, deleted or outside the scope.
    pub async fn edit_dataset(
        conn: &mut PgConnection,
        scope: &TenantScope,
        dataset: &DatasetScope,
        change: DatasetChange<'_>,
    ) -> Result<DatasetRow, StoreError> {
        let (set_description, description) = match change.description {
            Some(description) => (true, description),
            None => (false, None),
        };
        sqlx::query_as!(
            StoredDataset,
            r#"UPDATE live_datasets d
             SET acl_mode = COALESCE($4, d.acl_mode),
                 description = CASE WHEN $5 THEN $6 ELSE d.description END
             FROM projects p
             WHERE p.project_id = ANY($1) AND p.project_id = $2
               AND d.project_id = p.project_id AND d.name = $3
             RETURNING d.name AS "name!", d.acl_mode AS "acl_mode!", d.description,
                       d.created_by AS "created_by!", d.created_at AS "created_at!""#,
            &scope.project_ids() as &[&str],
            dataset.project.as_ref(),
            dataset.dataset.as_str(),
            change.acl.map(AclMode::as_str),
            set_description,
            description,
        )
        .fetch_optional(&mut *conn)
        .await?
        .ok_or_else(|| StoreError::DatasetNotFound(dataset.clone()))?
        .try_into()
    }

    /// Locks live dataset `dataset` until the transaction ends and returns
    /// when it was created, in Unix microseconds: the identity a deletion
    /// is confirmed against (a name can be reused, a creation instant
    /// cannot). `None` when the scope's project has no such live dataset;
    /// [`StoreError::ProjectNotFound`] when the scope does not hold the
    /// project.
    pub async fn lock_dataset(
        conn: &mut PgConnection,
        scope: &TenantScope,
        dataset: &DatasetScope,
    ) -> Result<Option<i64>, StoreError> {
        scope
            .project(&dataset.project)
            .ok_or(StoreError::ProjectNotFound)?;
        Ok(sqlx::query_scalar!(
            r#"SELECT (EXTRACT(EPOCH FROM d.created_at) * 1000000)::bigint AS "micros!"
               FROM projects p
               JOIN live_datasets d ON d.project_id = p.project_id
               WHERE p.project_id = ANY($1) AND p.project_id = $2 AND d.name = $3
               FOR UPDATE OF d"#,
            &scope.project_ids() as &[&str],
            dataset.project.as_ref(),
            dataset.dataset.as_str(),
        )
        .fetch_optional(conn)
        .await?)
    }

    /// Deletes a live dataset and any live addon datasets attached to it: a
    /// tombstone until its purge, and their names are free at once;
    /// [`StoreError::DatasetNotFound`] when it is missing, deleted already or
    /// outside the scope.
    ///
    /// Runs in the caller's `READ COMMITTED` transaction:
    /// 1. Acquires the exclusive row lock on the target (waiting for any
    ///    concurrent `Addons::setup` or `deploy_graphql_api` holding `FOR SHARE`
    ///    to commit or roll back) and tombstones it.
    /// 2. Tombstones any live addon datasets and removes `dataset_addons` links.
    /// 3. Deletes dataset-scoped `graphql_apis` and `webhooks` (`dataset_name
    ///    <> '*'`) for both the dataset and its tombstoned addons before the
    ///    names can be reused, preventing ghost inheritance or race-condition
    ///    data loss on recreated datasets.
    pub async fn delete_dataset(
        conn: &mut PgConnection,
        scope: &TenantScope,
        dataset: &DatasetScope,
    ) -> Result<(), StoreError> {
        Self::delete_dataset_in(conn, &scope.project_ids() as &[&str], dataset).await
    }

    /// [`delete_dataset`](Self::delete_dataset) among `projects`: also the data
    /// plane's [`Catalog::delete_dataset`](crate::Catalog::delete_dataset).
    pub(crate) async fn delete_dataset_in(
        conn: &mut PgConnection,
        projects: &[&str],
        dataset: &DatasetScope,
    ) -> Result<(), StoreError> {
        let Some(deleted_id) = sqlx::query_scalar!(
            r#"UPDATE live_datasets d SET deleted_at = now()
               FROM projects p
               WHERE p.project_id = ANY($1) AND p.project_id = $2
                 AND d.project_id = p.project_id AND d.name = $3
               RETURNING d.dataset_id AS "dataset_id!""#,
            projects as &[&str],
            dataset.project.as_ref(),
            dataset.dataset.as_str(),
        )
        .fetch_optional(&mut *conn)
        .await?
        else {
            return Err(StoreError::DatasetNotFound(dataset.clone()));
        };
        let mut deleted_names = sqlx::query_scalar!(
            r#"WITH addons AS (
                 UPDATE live_datasets a SET deleted_at = now()
                 FROM dataset_addons da, projects p
                 WHERE p.project_id = ANY($1) AND p.project_id = $2
                   AND a.project_id = p.project_id
                   AND da.addon_for = $3
                   AND a.dataset_id = da.dataset_id
                 RETURNING a.name
               ),
               unlinked AS (
                 DELETE FROM dataset_addons da
                 USING projects p
                 WHERE p.project_id = ANY($1) AND p.project_id = $2
                   AND (da.dataset_id = $3 OR da.addon_for = $3)
               )
               SELECT name AS "name!" FROM addons"#,
            projects as &[&str],
            dataset.project.as_ref(),
            deleted_id,
        )
        .fetch_all(&mut *conn)
        .await?;
        deleted_names.push(dataset.dataset.as_str().to_owned());
        sqlx::query!(
            "DELETE FROM public.mirror_state m
             USING public.projects p
             WHERE p.project_id = ANY($1) AND p.project_id = $2
               AND m.dataset_id = $3",
            projects as &[&str],
            dataset.project.as_ref(),
            deleted_id,
        )
        .execute(&mut *conn)
        .await?;
        delete_dataset_scoped_resources(conn, projects, &dataset.project, &deleted_names).await
    }
}

async fn delete_dataset_scoped_resources(
    conn: &mut PgConnection,
    project_ids: &[&str],
    project: &ProjectId,
    dataset_names: &[String],
) -> Result<(), StoreError> {
    sqlx::query!(
        "DELETE FROM graphql_apis g
         WHERE g.project_id = ANY($1) AND g.project_id = $2
           AND g.dataset_name = ANY($3)",
        project_ids as &[&str],
        project.as_ref(),
        dataset_names,
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        "DELETE FROM webhooks w
         WHERE w.project_id = ANY($1) AND w.project_id = $2
           AND w.dataset_name = ANY($3)
           AND w.dataset_name <> '*'",
        project_ids as &[&str],
        project.as_ref(),
        dataset_names,
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// A dataset to create ([`ManageCatalog::create_dataset`]).
#[derive(Debug, Clone, Copy)]
pub struct NewDataset<'a> {
    /// Its project and name.
    pub dataset: &'a DatasetScope,
    /// Its ACL mode.
    pub acl: AclMode,
    /// Free text.
    pub description: Option<&'a str>,
    /// Its embeddings settings.
    pub embeddings: EmbeddingsInput<'a>,
    /// The user (or robot) id that created it.
    pub created_by: &'a str,
}

impl<'a> NewDataset<'a> {
    /// `dataset` with `acl`, by `created_by`: no description, embeddings
    /// off.
    #[must_use]
    pub const fn new(dataset: &'a DatasetScope, acl: AclMode, created_by: &'a str) -> Self {
        Self {
            dataset,
            acl,
            description: None,
            embeddings: EmbeddingsInput::Disabled,
            created_by,
        }
    }
}

/// What [`ManageCatalog::edit_dataset`] changes: `None` keeps a field;
/// `description: Some(None)` clears the description.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DatasetChange<'a> {
    /// The new ACL mode.
    pub acl: Option<AclMode>,
    /// The new description.
    pub description: Option<Option<&'a str>>,
}
