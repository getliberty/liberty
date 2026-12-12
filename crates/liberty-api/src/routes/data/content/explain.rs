//! Query execution and `groq.explain` support for [`ProjectReads`].

use liberty_auth::Identity;
use liberty_core::{DatasetScope, Perspective};
use liberty_manage::ProjectIdentity;
use liberty_manage::content::{ExplainResult, ExplainScan};
use liberty_store::{ScanExplain, ScanSummaries};
use liberty_wire::Explain;

use super::{ProjectQuery, ProjectReads, input_bytes};
use crate::admission::RequestBudget;
use crate::error::ApiError;
use crate::extract::perspective;
use crate::routes::data::query::{Answer, DatasetQuery};

impl ProjectReads {
    /// Evaluate a read-only query under the selected project's grants and
    /// return its bounded result together with execution timing, compile cache
    /// status, canonical perspective, and per-scan SQL pushdown plans.
    /// Parameterized SQL is included for built-in project administrators only
    /// (SEC-9 `allow_explain`).
    pub async fn explain(
        &self,
        proof: ProjectIdentity,
        scope: &DatasetScope,
        query: ProjectQuery,
    ) -> Result<ExplainResult, ApiError> {
        let identity = proof.into_identity_for(&scope.project)?;
        let bytes = input_bytes(
            &(
                &query.text,
                &query.params,
                query.version,
                &query.perspective,
            ),
            self.query_limit,
        )?;
        let (_slot, budget) = self.admission.admit(None, bytes)?;
        let work = std::pin::pin!(self.execute_query(
            &identity,
            scope,
            query,
            Some(Explain::WithResult),
            &budget,
        ));
        let (answer, perspective) = tokio::time::timeout_at(budget.deadline, work)
            .await
            .map_err(|elapsed| {
                tracing::warn!(%elapsed, "content explain exceeded request deadline");
                ApiError::Timeout {
                    duration: budget.timeout,
                    gate: budget.waiting_gate.current(),
                }
            })??;
        let elapsed = budget.started.elapsed();
        let elapsed_us = elapsed
            .as_secs()
            .saturating_mul(1_000_000)
            .saturating_add(u64::from(elapsed.subsec_micros()));
        let evaluated = answer.evaluated;
        let scans = explain_scans(answer.explain, &evaluated.scans, evaluated.explain);
        let compile_cache_hit = evaluated.compile_cache_hit;
        let (json, _lease) = evaluated.result.into_parts();
        let result = serde_json::from_str(&json)
            .map_err(|error| ApiError::internal(format!("content result: {error}")))?;
        Ok(ExplainResult {
            result,
            elapsed_us,
            compile_cache_hit,
            perspective: perspective.to_string(),
            scans,
        })
    }

    pub(super) async fn execute_query(
        &self,
        identity: &Identity,
        scope: &DatasetScope,
        query: ProjectQuery,
        explain: Option<Explain>,
        budget: &RequestBudget,
    ) -> Result<(Answer, Perspective), ApiError> {
        let perspective = match query.perspective.as_deref() {
            None => Perspective::Published,
            value => perspective::resolve(value, query.version)?,
        };
        let answer = DatasetQuery {
            text: &query.text,
            params: query.params,
            version: query.version,
            perspective: &perspective,
            explain,
            source_map: None,
        }
        .execute(
            &self.grants,
            scope,
            identity,
            budget,
            self.query_limits,
            &self.compiled_queries,
        )
        .await?;
        Ok((answer, perspective))
    }
}

fn explain_scans(
    include_sql: bool,
    summaries: &ScanSummaries,
    detailed: Vec<ScanExplain>,
) -> Vec<ExplainScan> {
    if include_sql {
        detailed
            .into_iter()
            .take(ScanExplain::MAX_SCANS)
            .map(|scan| ExplainScan {
                coverage: scan.coverage.into(),
                fallback: scan.fallback.map(Into::into),
                sql: Some(scan.sql),
            })
            .collect()
    } else {
        summaries
            .iter()
            .take(ScanExplain::MAX_SCANS)
            .map(|scan| ExplainScan {
                coverage: scan.coverage.into(),
                fallback: scan.fallback.map(Into::into),
                sql: None,
            })
            .collect()
    }
}
