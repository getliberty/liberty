//! Datasets: resolution by `(project, name)` (one unique-index lookup,
//! never cached), listing, creation, get-or-create (`ensure`), embeddings settings and deletion.
//! Listing, creation and deletion run the management catalog's statements
//! (`manage/datasets/`) with a one-project scope: the data plane's callers
//! authorized the project.

mod embeddings;
mod ensure;
mod schemas;

pub use schemas::{ManifestDeployment, WorkspaceManifest};

use liberty_core::{AclMode, DatasetScope, ProjectId};
use sqlx::{Acquire as _, PgExecutor};

pub use embeddings::{
    EmbeddingsInput, ProjectionTooLong, StoredEmbeddingsSettings, StoredEmbeddingsStatus,
    StoredEmbeddingsStatusError,
};
pub use ensure::DatasetOrigin;

use super::model::decode;
use super::{Catalog, DatasetHandle, DatasetRow};
use crate::error::StoreError;
use crate::manage::{ManageCatalog, NewDataset};
use crate::pool::Statement;

impl Catalog {
    /// Resolves `scope` on the pool ([`resolve_on`]).
    ///
    /// Boxed so callers holding both `Store::open_source` and `Store::dataset`
    /// in one future (`Documents`) stay well below `clippy::large_futures`.
    pub(crate) async fn resolve(&self, scope: &DatasetScope) -> Result<DatasetHandle, StoreError> {
        Box::pin(async {
            let mut conn = self.pool.acquire().await?;
            self.pool
                .statements()
                .observe_with_rows(
                    Statement::ResolveDataset,
                    resolve_on(&mut *conn, scope),
                    |_| 1,
                )
                .await
        })
        .await
    }

    /// The project's live datasets, by name; [`StoreError::ProjectNotFound`]
    /// when the project is absent.
    pub async fn datasets(&self, project: &ProjectId) -> Result<Vec<DatasetRow>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        ManageCatalog::datasets_in(&mut conn, &[project.as_ref()], project).await
    }

    /// All live [`DatasetHandle`]s in `project`, ordered by dataset name;
    /// [`StoreError::ProjectNotFound`] when the project is absent. Reads
    /// `live_datasets` so tombstoned datasets are excluded.
    pub async fn dataset_handles(
        &self,
        project: &ProjectId,
    ) -> Result<Vec<DatasetHandle>, StoreError> {
        let rows = sqlx::query!(
            r#"SELECT d.dataset_id AS "dataset_id?", d.name AS "name?", d.acl_mode AS "acl_mode?"
                 FROM projects p
                 LEFT JOIN live_datasets d ON d.project_id = p.project_id
                WHERE p.project_id = $1
                ORDER BY d.name ASC"#,
            project.as_str(),
        )
        .fetch_all(&self.pool)
        .await?;
        if rows.is_empty() {
            return Err(StoreError::ProjectNotFound);
        }
        rows.into_iter()
            .filter_map(|row| match (row.dataset_id, row.name, row.acl_mode) {
                (Some(id), Some(name), Some(acl_mode)) => Some((id, name, acl_mode)),
                _ => None,
            })
            .map(|(id, name, acl_mode)| {
                Ok(DatasetHandle {
                    id,
                    scope: DatasetScope {
                        project: project.clone(),
                        dataset: decode("datasets.name", name)?,
                    },
                    acl_mode: decode("datasets.acl_mode", acl_mode)?,
                })
            })
            .collect()
    }

    /// Creates a dataset without embeddings; [`StoreError::DatasetExists`]
    /// when the name is taken, [`StoreError::ProjectNotFound`] without the
    /// project.
    pub async fn create_dataset(
        &self,
        scope: &DatasetScope,
        acl: AclMode,
        description: Option<&str>,
        created_by: &str,
    ) -> Result<DatasetRow, StoreError> {
        let new = NewDataset {
            dataset: scope,
            acl,
            description,
            embeddings: EmbeddingsInput::Disabled,
            created_by,
        };
        let mut conn = self.pool.acquire().await?;
        let mut tx = conn.begin().await?;
        let row =
            ManageCatalog::create_dataset_in(&mut tx, &[scope.project.as_ref()], &new).await?;
        tx.commit().await?;
        Ok(row)
    }

    /// Tombstones a live dataset (and any attached addons and dataset-scoped
    /// resources) via MD4's [`ManageCatalog::delete_dataset`]; returns
    /// [`StoreError::DatasetNotFound`] when the dataset is missing or already
    /// deleted.
    pub async fn delete_dataset(&self, scope: &DatasetScope) -> Result<(), StoreError> {
        let mut conn = self.pool.acquire().await?;
        let mut tx = conn.begin().await?;
        ManageCatalog::delete_dataset_in(&mut tx, &[scope.project.as_ref()], scope).await?;
        tx.commit().await?;
        Ok(())
    }
}

/// Row columns read by [`resolve_live_row`] in one statement (two unique-index
/// lookups on `projects` and `live_datasets`).
pub(crate) struct LiveDatasetRow {
    pub(crate) dataset_id: i32,
    pub(crate) acl_mode: String,
    pub(crate) asset_access: String,
}

/// Resolves `scope` to its live dataset columns in one statement:
/// [`StoreError::ProjectNotFound`] without the project,
/// [`StoreError::DatasetNotFound`] without a live dataset. Never cached:
/// `acl_mode` and `asset_access` are security state.
pub(crate) async fn resolve_live_row<'e>(
    executor: impl PgExecutor<'e>,
    scope: &DatasetScope,
) -> Result<LiveDatasetRow, StoreError> {
    let row = sqlx::query!(
        r#"SELECT d.dataset_id AS "dataset_id?",
                  d.acl_mode AS "acl_mode?",
                  d.asset_access AS "asset_access?"
               FROM projects p
               LEFT JOIN live_datasets d ON d.project_id = p.project_id AND d.name = $2
               WHERE p.project_id = $1"#,
        scope.project.as_str(),
        scope.dataset.as_str(),
    )
    .fetch_optional(executor)
    .await?
    .ok_or(StoreError::ProjectNotFound)?;
    let (Some(dataset_id), Some(acl_mode), Some(asset_access)) =
        (row.dataset_id, row.acl_mode, row.asset_access)
    else {
        return Err(StoreError::DatasetNotFound(scope.clone()));
    };
    Ok(LiveDatasetRow {
        dataset_id,
        acl_mode,
        asset_access,
    })
}

/// Resolves `scope` to its row id and **current** ACL mode with one
/// statement (two unique-index lookups) on `executor` (the pool, or a query
/// snapshot's transaction, so its access is decided in the snapshot it
/// reads): [`StoreError::ProjectNotFound`] without the project,
/// [`StoreError::DatasetNotFound`] without the dataset. Not cached:
/// `acl_mode` is security state, and a cached copy would keep a dataset
/// switched to private publicly readable. Document fetch folds the same
/// lookup into its own statement (`documents::fetch`).
pub(crate) async fn resolve_on<'e>(
    executor: impl PgExecutor<'e>,
    scope: &DatasetScope,
) -> Result<DatasetHandle, StoreError> {
    let row = resolve_live_row(executor, scope).await?;
    Ok(DatasetHandle {
        id: row.dataset_id,
        scope: scope.clone(),
        acl_mode: decode("datasets.acl_mode", row.acl_mode)?,
    })
}

#[cfg(test)]
mod tests {
    use crate::sql_lint::{literals, sources, sql_of, src};

    /// Statements that may name the `datasets` table: the file, the exact
    /// line that names it, and why. Only `INSERT INTO datasets` needs none.
    const ALLOWED: [(&str, &str, &str); 4] = [
        (
            "manage/projects/writes.rs",
            "SELECT 1 FROM public.datasets d WHERE d.deleted_at IS NOT NULL",
            "project deletion checks for tombstoned datasets still awaiting purge (only reads deleted rows)",
        ),
        (
            "manage/purge/pass.rs",
            "FROM public.datasets WHERE deleted_at IS NOT NULL",
            "tombstoned dataset background purge (task MD4; only reads deleted rows)",
        ),
        (
            "manage/purge/rows.rs",
            "\"DELETE FROM public.datasets WHERE dataset_id = $1 AND deleted_at IS NOT NULL\",",
            "tombstoned dataset background purge (task MD4; deletes drained tombstones only)",
        ),
        (
            "manage/purge/rows.rs",
            "r#\"SELECT EXISTS (SELECT 1 FROM public.datasets WHERE deleted_at IS NOT NULL) AS \"has_more!\"\"#,",
            "tombstoned dataset background purge (task MD4; checks remaining tombstones)",
        ),
    ];

    /// The line numbers in `sql` that name the `datasets` table, however
    /// it is reached (`FROM`, `JOIN`, a comma join, `USING`, `MERGE`,
    /// `UPDATE`, `TABLE`), except `INSERT INTO datasets`.
    fn table_names(sql: &str) -> Vec<usize> {
        let mut found = Vec::new();
        let mut previous = [String::new(), String::new()];
        for (number, line) in sql.lines().enumerate() {
            let words = line
                .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '.'))
                .filter(|word| !word.is_empty());
            for word in words.map(str::to_ascii_lowercase) {
                let table = word.strip_prefix("public.").unwrap_or(&word);
                if table == "datasets" && previous != ["insert", "into"] {
                    found.push(number + 1);
                }
                previous = [std::mem::take(&mut previous[1]), word];
            }
        }
        found
    }

    /// Whether line `number` of `text` in `name` is an allowed statement.
    fn allowed(name: &str, text: &str, number: usize) -> bool {
        let line = text.lines().nth(number - 1).unwrap().trim();
        ALLOWED
            .iter()
            .any(|(file, statement, _)| *file == name && *statement == line)
    }

    /// A statement that forgot `deleted_at IS NULL` would serve or change
    /// a deleted dataset, so every statement in `src/` reads the
    /// `live_datasets` view (migration 0023) instead of the table.
    #[test]
    fn no_statement_reads_the_datasets_table() {
        let mut files = Vec::new();
        sources(&src(), &mut files);
        for known in [
            "catalog/datasets.rs",
            "assets/lookup.sql",
            "manage/datasets/listing.rs",
            "manage/datasets/writes.rs",
        ] {
            assert!(
                files.iter().any(|(name, _)| name == known),
                "{known} not found"
            );
        }
        let offenders: Vec<String> = files
            .iter()
            .flat_map(|(name, text)| {
                let lines = table_names(&sql_of(name, text)).into_iter();
                lines
                    .filter(|&line| !allowed(name, text, line))
                    .map(move |line| format!("{name}:{line}"))
            })
            .collect();
        assert!(offenders.is_empty(), "read `live_datasets`: {offenders:?}");
    }

    #[test]
    fn a_table_name_is_found_however_it_is_reached() {
        let sql = "SELECT 1 FROM datasets d\nLEFT JOIN\n  public.datasets x\nUPDATE Datasets SET\n\
                   FROM projects p, datasets d\nDELETE FROM x USING datasets\nMERGE INTO datasets\n\
                   TABLE datasets";
        assert_eq!(table_names(sql), [1, 3, 4, 5, 6, 7, 8]);
        let fine = "FROM live_datasets d JOIN projects p\nINSERT INTO datasets (name)";
        assert_eq!(table_names(fine), [0_usize; 0]);
    }

    #[test]
    fn the_sql_of_rust_source_is_its_string_literals() {
        let rust = "mod datasets; // FROM datasets\nlet q = '\"'; query!(\"FROM \\\"x\\\" y\");\n\
                    query!(r#\"SELECT \"a\" FROM datasets\"#, datasets::f(\"datasets.acl_mode\"))";
        assert_eq!(table_names(&literals(rust)), [3]);
    }
}
