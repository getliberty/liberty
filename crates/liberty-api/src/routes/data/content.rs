//! Bounded selected-project reads for a standalone transport. A call consumes
//! one fresh proof. Neither a server credential nor an arbitrary identity can
//! be substituted by an adapter.

mod explain;

use std::sync::Arc;

use axum::body::Bytes;
use liberty_auth::Identity;
use liberty_core::{ApiVersion, DatasetScope, DocumentId, Limits, QueryLimits, QueryMemory, Rev};
use liberty_groq::QueryCache;
use liberty_manage::ProjectIdentity;
use liberty_store::{RequestedId, Store};
use liberty_wire::DocParams;
use liberty_wire::actions::{Action as WireAction, ActionsRequest};
use serde_json::{Map, Value};

use super::{actions, commit, doc};
use crate::admission::RequestBudget;
use crate::admission::bounded_json::bounded_json_len;
use crate::admission::budget::RequestAdmission;
use crate::admission::commit_permits::CommitPermits;
use crate::admission::result_memory::{HeldJson, ResultMemory};
use crate::error::{ApiError, BadRequestKind};
use crate::state::{AppStateError, check_request_timeout, partitioned};

/// A GROQ read. The result is the evaluated value alone, without query text,
/// execution plans or source maps.
pub struct ProjectQuery {
    /// GROQ source.
    pub text: String,
    /// Values bound to named parameters.
    pub params: Map<String, Value>,
    /// GROQ dialect and perspective feature gates.
    pub version: ApiVersion,
    /// Published when absent, including for legacy dialects.
    pub perspective: Option<String>,
}

/// Shared admission, deadlines and memory for a standalone content reader.
/// Create once per process. The transport must also bound its input before
/// parsing and the final encoded envelope before sending.
pub struct ProjectReads {
    grants: crate::framework::GrantResolver,
    admission: RequestAdmission,
    commit_permits: CommitPermits,
    query_limits: QueryLimits,
    /// The compiled queries this reader reuses (`Limits::query_cache`).
    compiled_queries: Arc<QueryCache>,
    request_limit: usize,
    query_limit: usize,
}

enum Read<'a> {
    Document(&'a DocumentId),
    Query(ProjectQuery),
}

impl ProjectReads {
    /// Split the default process budget across the store's query slots,
    /// respecting any tighter per-evaluation limits supplied by the caller.
    /// Refuse a deadline that would outlive the store's query snapshot.
    pub fn new(store: Store, limits: &Limits) -> Result<Self, AppStateError> {
        check_request_timeout(&store, limits.http.request_timeout)?;
        let (slots, gates) = partitioned(store.max_connections(), &limits.http);
        let ceiling = QueryMemory::DEFAULT.per_evaluation(slots);
        let mut query_limits = limits.query;
        let memory = &mut query_limits.memory;
        memory.scan = memory.scan.min(ceiling.scan);
        memory.join = memory.join.min(ceiling.join);
        memory.cache = memory.cache.min(ceiling.cache);
        memory.output = memory.output.min(ceiling.output);
        let results =
            ResultMemory::new(slots, memory.output.min(limits.mcp.max_result_bytes as u64))
                .with_staging(gates.store_slots.capacity());
        Ok(Self {
            grants: crate::framework::GrantResolver::new(store),
            admission: RequestAdmission::new(&limits.http, gates, results),
            commit_permits: CommitPermits::new(
                limits.write.commit_connections,
                limits.write.max_concurrent_commits_per_dataset,
            ),
            query_limits,
            compiled_queries: Arc::new(QueryCache::new(limits.query_cache)),
            request_limit: limits.mcp.max_request_bytes,
            query_limit: limits
                .request
                .query_body_bytes
                .min(limits.mcp.max_request_bytes),
        })
    }

    /// Execute one content write action through the exact `/data/actions`
    /// decode, grant-resolution (`ResolvedCommitAccess`) and `Store::commit`
    /// pipeline. Zero second write path. When `if_revision` is `Some(rev)`,
    /// pins a discard action to that expected `_rev` (HTTP 409 on mismatch).
    pub async fn action(
        &self,
        proof: ProjectIdentity,
        scope: &DatasetScope,
        action: WireAction<Value, Value>,
        version: ApiVersion,
        dry_run: bool,
        if_revision: Option<Rev>,
    ) -> Result<Value, ApiError> {
        let identity = proof.into_identity_for(&scope.project)?;
        let author = commit::author_of(&identity, &scope.project)?;
        let payload = ActionsRequest {
            actions: vec![action],
            transaction_id: None,
            dry_run,
            skip_cross_dataset_reference_validation: false,
        };
        let bytes = input_bytes(&payload, self.request_limit)?;
        let raw = serde_json::to_vec(&payload)
            .map_err(|error| ApiError::internal(format!("content action encode: {error}")))?;
        let _permit = self.commit_permits.try_acquire(scope)?;
        let (_slot, budget) = self.admission.admit(None, bytes)?;
        let work = std::pin::pin!(actions::execute(
            &self.grants,
            &budget,
            scope,
            &identity,
            author,
            Bytes::from(raw),
            version,
            self.query_limits.memory,
            budget.timeout,
            None,
            if_revision,
        ));
        let (response, _outcome) = tokio::time::timeout_at(budget.deadline, work)
            .await
            .map_err(|elapsed| {
                tracing::warn!(%elapsed, "content write exceeded request deadline");
                ApiError::Timeout {
                    duration: budget.timeout,
                    gate: budget.waiting_gate.current(),
                }
            })??;
        serde_json::to_value(response)
            .map_err(|error| ApiError::internal(format!("content action result: {error}")))
    }

    /// The document response, including the same omissions as the HTTP API.
    pub async fn document(
        &self,
        identity: ProjectIdentity,
        scope: &DatasetScope,
        id: &DocumentId,
    ) -> Result<Value, ApiError> {
        self.run(identity, scope, Read::Document(id)).await
    }

    /// Evaluate a read-only query under the selected project's grants.
    pub async fn query(
        &self,
        identity: ProjectIdentity,
        scope: &DatasetScope,
        query: ProjectQuery,
    ) -> Result<Value, ApiError> {
        self.run(identity, scope, Read::Query(query)).await
    }

    async fn run(
        &self,
        proof: ProjectIdentity,
        scope: &DatasetScope,
        read: Read<'_>,
    ) -> Result<Value, ApiError> {
        let identity = proof.into_identity_for(&scope.project)?;
        let bytes = match &read {
            Read::Document(id) => input_bytes(id, self.request_limit)?,
            Read::Query(q) => input_bytes(
                &(&q.text, &q.params, q.version, &q.perspective),
                self.query_limit,
            )?,
        };
        let (_slot, budget) = self.admission.admit(None, bytes)?;
        let work = std::pin::pin!(self.execute(&identity, scope, read, &budget));
        let held = tokio::time::timeout_at(budget.deadline, work)
            .await
            .map_err(|elapsed| {
                tracing::warn!(%elapsed, "content read exceeded request deadline");
                ApiError::Timeout {
                    duration: budget.timeout,
                    gate: budget.waiting_gate.current(),
                }
            })??;
        // Parse only bounded JSON, retaining the reservation through decoding.
        let (json, _lease) = held.into_parts();
        serde_json::from_str(&json)
            .map_err(|error| ApiError::internal(format!("content result: {error}")))
    }

    async fn execute(
        &self,
        identity: &Identity,
        scope: &DatasetScope,
        read: Read<'_>,
        budget: &RequestBudget,
    ) -> Result<HeldJson, ApiError> {
        match read {
            Read::Document(id) => {
                let ids = vec![RequestedId::Document(id.clone())];
                let (json, _proof) = doc::read::fetch(
                    &self.grants,
                    scope,
                    identity,
                    ids,
                    &DocParams::default(),
                    budget,
                )
                .await?;
                Ok(json)
            }
            Read::Query(query) => {
                let (answer, _) = self
                    .execute_query(identity, scope, query, None, budget)
                    .await?;
                Ok(answer.evaluated.result)
            }
        }
    }
}

/// Charge the complete typed input in O(input bytes) time and O(nesting depth)
/// stack space, without building another copy of the parameter map.
fn input_bytes(fields: &impl serde::Serialize, limit: usize) -> Result<usize, ApiError> {
    bounded_json_len(fields, limit).map_err(|error| {
        if error.is_io() {
            ApiError::BadRequest {
                kind: BadRequestKind::Validation,
                description: "Content read exceeds the request size limit".to_owned(),
            }
        } else {
            ApiError::internal(format!("content request: {error}"))
        }
    })
}
