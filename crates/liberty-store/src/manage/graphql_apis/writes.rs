//! Deploying and undeploying a GraphQL API of the scope's projects, and
//! locking one for a confirmed undeploy.

use liberty_core::{DatasetScope, GraphqlTag};
use serde_json::value::RawValue;
use sqlx::{Connection, PgConnection};

use super::{GraphqlApiRow, StoredApi};
use crate::error::StoreError;
use crate::manage::savepoint::{Refusal, settle};
use crate::manage::scope::{ManageCatalog, TenantScope};

impl ManageCatalog {
    /// Deploys (or redeploys) the API at `dataset` and `tag`;
    /// [`StoreError::DatasetNotFound`] when the dataset is missing, deleted
    /// (also concurrently: the dataset row is read `FOR SHARE`, so a
    /// tombstone in flight is waited for and then excludes it), purged, or
    /// outside the scope. A refusal rolls back only this statement.
    pub async fn deploy_graphql_api(
        conn: &mut PgConnection,
        scope: &TenantScope,
        dataset: &DatasetScope,
        tag: &GraphqlTag,
        generation: &str,
        playground_enabled: bool,
        spec: &RawValue,
    ) -> Result<GraphqlApiRow, StoreError> {
        let mut savepoint = conn.begin().await?;
        let deployed = sqlx::query_as!(
            StoredApi,
            "INSERT INTO graphql_apis (project_id, dataset_name, tag, generation,
                                       playground_enabled, spec)
             SELECT d.project_id, d.name, $4, $5, $6, $7::text::json FROM live_datasets d
             WHERE d.project_id = ANY($1) AND d.project_id = $2 AND d.name = $3
             FOR SHARE OF d
             ON CONFLICT (project_id, dataset_name, tag) DO UPDATE
             SET generation = EXCLUDED.generation,
                 playground_enabled = EXCLUDED.playground_enabled,
                 spec = EXCLUDED.spec, updated_at = now()
             RETURNING dataset_name, tag, generation, playground_enabled, created_at, updated_at",
            &scope.project_ids() as &[&str],
            dataset.project.as_ref(),
            dataset.dataset.as_str(),
            tag.as_str(),
            generation,
            playground_enabled,
            spec.get(),
        )
        .fetch_optional(&mut *savepoint)
        .await;
        match settle(savepoint, deployed).await? {
            Ok(Some(row)) => row.try_into(),
            Ok(None) | Err(Refusal::ParentGone) => {
                Err(StoreError::DatasetNotFound(dataset.clone()))
            }
            // `ON CONFLICT … DO UPDATE` leaves no unique constraint to break.
            Err(Refusal::Taken(error)) => Err(error.into()),
        }
    }

    /// When the API at `dataset` and `tag` was first deployed, in Unix
    /// microseconds, with its row locked (`FOR UPDATE`): the identity an
    /// undeploy is confirmed against (a dataset and tag can be deployed
    /// again, a first-deploy instant cannot). `None` when no API is
    /// deployed there or its dataset is deleted;
    /// [`StoreError::ProjectNotFound`] when the scope does not hold the
    /// project.
    pub async fn lock_graphql_api(
        conn: &mut PgConnection,
        scope: &TenantScope,
        dataset: &DatasetScope,
        tag: &GraphqlTag,
    ) -> Result<Option<i64>, StoreError> {
        scope
            .project(&dataset.project)
            .ok_or(StoreError::ProjectNotFound)?;
        Ok(sqlx::query_scalar!(
            r#"SELECT (EXTRACT(EPOCH FROM g.created_at) * 1000000)::bigint AS "micros!"
               FROM graphql_apis g
               JOIN live_datasets d ON d.project_id = g.project_id AND d.name = g.dataset_name
               WHERE g.project_id = ANY($1) AND g.project_id = $2
                 AND g.dataset_name = $3 AND g.tag = $4
               FOR UPDATE OF g"#,
            &scope.project_ids() as &[&str],
            dataset.project.as_ref(),
            dataset.dataset.as_str(),
            tag.as_str(),
        )
        .fetch_optional(conn)
        .await?)
    }

    /// Removes the API at `dataset` and `tag`;
    /// [`StoreError::GraphqlApiNotFound`] when none is deployed there or the
    /// project is outside the scope.
    pub async fn undeploy_graphql_api(
        conn: &mut PgConnection,
        scope: &TenantScope,
        dataset: &DatasetScope,
        tag: &GraphqlTag,
    ) -> Result<(), StoreError> {
        let removed = sqlx::query!(
            "DELETE FROM graphql_apis g
             WHERE g.project_id = ANY($1) AND g.project_id = $2
               AND g.dataset_name = $3 AND g.tag = $4",
            &scope.project_ids() as &[&str],
            dataset.project.as_ref(),
            dataset.dataset.as_str(),
            tag.as_str(),
        )
        .execute(&mut *conn)
        .await?;
        if removed.rows_affected() == 0 {
            return Err(StoreError::GraphqlApiNotFound);
        }
        Ok(())
    }
}
