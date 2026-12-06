//! Bounded, grant-filtered scan of incoming references across authorized
//! datasets (`scan.sql`, `count.sql`). Human review: access.

use liberty_core::{DocumentId, ProjectId, RequestLimits};
use liberty_value::Value;

use super::model::{IncomingReference, IncomingReferencesRequest, IncomingReferencesResult};
use super::paths::{
    MAX_PATHS_PER_DOCUMENT, MAX_TOTAL_REFERENCE_PATHS, ReferenceTarget, extract_reference_paths,
};
use crate::catalog::DatasetHandle;
use crate::documents::ReadAccess;
use crate::error::StoreError;
use crate::pool::TrackedPool;
use crate::store::Store;

/// Keyset batch size per SQL round trip.
const SCAN_BATCH: usize = 256;

impl Store {
    /// Finds documents in `sources` referencing `(project, request.target_dataset,
    /// request.target_id)`, enforcing each source dataset's [`ReadAccess`] and
    /// a single global candidate budget across all scanned datasets.
    ///
    /// Callers resolve [`ReadAccess`] per dataset before calling (skipping
    /// datasets where `access.allows_nothing()` is true). Every matching row is
    /// additionally verified against its dataset's `ReadAccess` before being
    /// counted in `total_count` or returned in `references`.
    pub async fn incoming_references(
        &self,
        project: &ProjectId,
        sources: &[(DatasetHandle, ReadAccess)],
        request: &IncomingReferencesRequest,
    ) -> Result<IncomingReferencesResult, StoreError> {
        incoming_references_with_budget(
            &self.pool,
            project,
            sources,
            request,
            ScanBudget {
                remaining_candidates: RequestLimits::MAX_INCOMING_REFERENCE_CANDIDATES,
                remaining_paths: MAX_TOTAL_REFERENCE_PATHS,
            },
        )
        .await
    }
}

/// Shared scan and path-extraction budget enforced globally across all datasets
/// in one [`Store::incoming_references`] call.
struct ScanBudget {
    remaining_candidates: usize,
    remaining_paths: usize,
}

async fn incoming_references_with_budget(
    pool: &TrackedPool,
    project: &ProjectId,
    sources: &[(DatasetHandle, ReadAccess)],
    request: &IncomingReferencesRequest,
    mut budget: ScanBudget,
) -> Result<IncomingReferencesResult, StoreError> {
    let target_id_text = request.target_id.to_string();
    let target = ReferenceTarget {
        project: project.as_str(),
        dataset: request.target_dataset.as_str(),
        document_id: &target_id_text,
    };
    let mut total_count = 0usize;
    let mut references = Vec::with_capacity(request.limit.get().min(SCAN_BATCH));
    for (source, access) in sources {
        if budget.remaining_candidates == 0 {
            break;
        }
        if access.allows_nothing() {
            continue;
        }
        let ctx = ScanContext {
            source,
            access,
            target,
            request,
            is_internal: source.scope.dataset == request.target_dataset,
            root_only: matches!(access, ReadAccess::PublicRootIds),
        };
        scan_dataset(pool, &ctx, &mut budget, &mut total_count, &mut references).await?;
    }
    Ok(IncomingReferencesResult {
        total_count,
        references,
    })
}

struct ScanContext<'a> {
    source: &'a DatasetHandle,
    access: &'a ReadAccess,
    target: ReferenceTarget<'a>,
    request: &'a IncomingReferencesRequest,
    is_internal: bool,
    root_only: bool,
}

async fn scan_dataset(
    pool: &TrackedPool,
    ctx: &ScanContext<'_>,
    budget: &mut ScanBudget,
    total_count: &mut usize,
    references: &mut Vec<IncomingReference>,
) -> Result<(), StoreError> {
    let mut after_id = String::new();
    while budget.remaining_candidates > 0 {
        let remaining = budget.remaining_candidates;
        let need_more_items = references.len() < ctx.request.limit.get();
        if !need_more_items && !ctx.access.needs_body() {
            let extra = count_remaining(pool, ctx, &after_id, remaining).await?;
            *total_count = total_count.saturating_add(extra);
            budget.remaining_candidates = budget.remaining_candidates.saturating_sub(extra);
            break;
        }
        let batch_limit = remaining.min(SCAN_BATCH);
        let need_body = ctx.access.needs_body()
            || (need_more_items && !ctx.request.exclude_paths && budget.remaining_paths > 0);
        let rows = fetch_batch(pool, ctx, need_body, &after_id, batch_limit).await?;
        let eof = rows.len() < batch_limit;
        budget.remaining_candidates = budget.remaining_candidates.saturating_sub(rows.len());
        if let Some(last) = rows.last() {
            after_id.clone_from(&last.id);
        }
        for row in rows {
            process_row(row, ctx, budget, total_count, references)?;
        }
        if eof {
            break;
        }
    }
    Ok(())
}

struct RefRow {
    id: String,
    body: Option<String>,
}

async fn fetch_batch(
    pool: &TrackedPool,
    ctx: &ScanContext<'_>,
    need_body: bool,
    after_id: &str,
    limit: usize,
) -> Result<Vec<RefRow>, StoreError> {
    let limit_i64 = i64::try_from(limit).map_err(|e| StoreError::InvalidStoredValue {
        column: "documents.limit",
        value: limit.to_string(),
        reason: e.to_string(),
    })?;
    let rows = sqlx::query_file!(
        "src/documents/references/scan.sql",
        ctx.source.id,
        ctx.target.document_id,
        ctx.target.dataset,
        ctx.target.project,
        ctx.is_internal,
        ctx.root_only,
        need_body,
        after_id,
        limit_i64,
    )
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| RefRow {
            id: r.id,
            body: r.body,
        })
        .collect())
}

async fn count_remaining(
    pool: &TrackedPool,
    ctx: &ScanContext<'_>,
    after_id: &str,
    cap: usize,
) -> Result<usize, StoreError> {
    let cap_i64 = i64::try_from(cap).map_err(|e| StoreError::InvalidStoredValue {
        column: "documents.limit",
        value: cap.to_string(),
        reason: e.to_string(),
    })?;
    let row = sqlx::query_file!(
        "src/documents/references/count.sql",
        ctx.source.id,
        ctx.target.document_id,
        ctx.target.dataset,
        ctx.target.project,
        ctx.is_internal,
        ctx.root_only,
        after_id,
        cap_i64,
    )
    .fetch_one(pool)
    .await?;
    usize::try_from(row.count).map_err(|e| StoreError::InvalidStoredValue {
        column: "documents.count",
        value: row.count.to_string(),
        reason: e.to_string(),
    })
}

fn process_row(
    row: RefRow,
    ctx: &ScanContext<'_>,
    budget: &mut ScanBudget,
    total_count: &mut usize,
    references: &mut Vec<IncomingReference>,
) -> Result<(), StoreError> {
    if !row_allowed(&row, ctx.access)? {
        return Ok(());
    }
    let want_item = references.len() < ctx.request.limit.get();
    let paths = if want_item && !ctx.request.exclude_paths {
        let doc_cap = MAX_PATHS_PER_DOCUMENT.min(budget.remaining_paths);
        let extracted = if doc_cap == 0 {
            Vec::new()
        } else {
            let list = extract_row_paths(&row, ctx, doc_cap)?;
            budget.remaining_paths = budget.remaining_paths.saturating_sub(list.len());
            list
        };
        Some(extracted)
    } else {
        None
    };
    *total_count = total_count.saturating_add(1);
    if want_item {
        let document_id = parse_doc_id(row.id)?;
        references.push(IncomingReference {
            project_id: ctx.source.scope.project.clone(),
            dataset_name: ctx.source.scope.dataset.clone(),
            document_id,
            paths,
        });
    }
    Ok(())
}

fn row_allowed(row: &RefRow, access: &ReadAccess) -> Result<bool, StoreError> {
    if !access.needs_body() {
        return Ok(access.allows(&row.id));
    }
    let body = require_body(row, "body missing for grant-filtered reference row")?;
    access.allows_json_body(&row.id, body)
}

fn extract_row_paths(
    row: &RefRow,
    ctx: &ScanContext<'_>,
    max_paths: usize,
) -> Result<Vec<String>, StoreError> {
    let body = require_body(row, "body missing for path extraction")?;
    let parsed =
        Value::from_slice(body.as_bytes()).map_err(|error| StoreError::InvalidStoredValue {
            column: "documents.body",
            value: row.id.clone(),
            reason: error.to_string(),
        })?;
    Ok(extract_reference_paths(
        &parsed,
        &ctx.target,
        ctx.is_internal,
        max_paths,
    ))
}

fn require_body<'a>(row: &'a RefRow, reason: &str) -> Result<&'a str, StoreError> {
    row.body
        .as_deref()
        .ok_or_else(|| StoreError::InvalidStoredValue {
            column: "documents.body",
            value: row.id.clone(),
            reason: reason.to_owned(),
        })
}

fn parse_doc_id(id: String) -> Result<DocumentId, StoreError> {
    id.parse().map_err(
        |error: liberty_core::DocumentIdError| StoreError::InvalidStoredValue {
            column: "documents.id",
            value: id,
            reason: error.to_string(),
        },
    )
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;

    use liberty_core::{AclMode, DatasetScope};
    use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

    use super::*;
    use crate::{DocumentBody, NewProject, StoreOptions};

    #[sqlx::test]
    async fn global_candidate_and_path_budgets_cap_scans_across_multiple_datasets(
        pool: PgPoolOptions,
        connect: PgConnectOptions,
    ) {
        let store = Store::from_pool(pool.connect_lazy_with(connect), StoreOptions::TEST).unwrap();
        let project: ProjectId = "p1".parse().unwrap();
        store
            .catalog()
            .upsert_project(&NewProject::in_default_organization(
                project.clone(),
                "P1".to_owned(),
            ))
            .await
            .unwrap();

        let mut sources = Vec::new();
        for ds_name in ["d1", "d2", "d3"] {
            let scope = DatasetScope {
                project: project.clone(),
                dataset: ds_name.parse().unwrap(),
            };
            store
                .catalog()
                .create_dataset(&scope, AclMode::Public, None, "admin")
                .await
                .unwrap();
            let handle = store.dataset(&scope).await.unwrap();
            let docs: Vec<Result<DocumentBody, std::convert::Infallible>> = (0..4)
                .map(|i| {
                    let raw = format!(
                        r#"{{"_id":"{ds_name}-ref-{i}","_type":"post","a":{{"_type":"crossDatasetReference","_ref":"target-1","_dataset":"d1"}},"b":{{"_type":"crossDatasetReference","_ref":"target-1","_dataset":"d1"}}}}"#
                    );
                    Ok(DocumentBody::from_json(raw).unwrap())
                })
                .collect();
            store.import(&handle, docs, "seed").await.unwrap();
            sources.push((handle, ReadAccess::All));
        }

        let request = IncomingReferencesRequest {
            target_dataset: "d1".parse().unwrap(),
            target_id: "target-1".parse().unwrap(),
            exclude_paths: false,
            limit: NonZeroUsize::new(100).unwrap(),
        };

        // 3 datasets × 4 docs = 12 candidates total, but global cap is 5:
        // must stop across datasets at 5 (not 5 per dataset = 12).
        // Total path budget is 3: first doc gets 2 paths, second gets 1, rest 0.
        let res = incoming_references_with_budget(
            &store.pool,
            &project,
            &sources,
            &request,
            ScanBudget {
                remaining_candidates: 5,
                remaining_paths: 3,
            },
        )
        .await
        .unwrap();

        assert_eq!(res.total_count, 5);
        assert_eq!(res.references.len(), 5);
        let total_paths: usize = res
            .references
            .iter()
            .map(|r| r.paths.as_ref().unwrap().len())
            .sum();
        assert_eq!(total_paths, 3);
    }
}
