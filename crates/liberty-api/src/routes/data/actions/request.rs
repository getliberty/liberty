//! An actions request's body as one [`CommitRequest`]: the wire's [`ActionsRequest`] with documents and patches as
//! `liberty_value` values (key order and number text as sent; parsed by
//! `commit::parse_body`), then decoded into document actions (`decode`).
//!
//! Unknown body fields and action types are 400 `httpBadRequest`, as
//! Sanity answers `json: unknown field` (§5.1); URL parameters are the
//! handler's (only `tag`, OQ-9).

use std::time::Duration;

use axum::body::Bytes;
use liberty_auth::Identity;
use liberty_core::{ApiVersion, DatasetScope, EvaluationMemory, Rev, WriteLimits};
use liberty_mutate::{Action, ArrayKeys, VersionAction};
use liberty_store::new_transaction_id;
use liberty_store::{
    ActionBatch, Author, CommitBody, CommitMode, CommitOutcome, CommitRequest, ReadAccess,
    ReleaseBatch, VariantBatch, WriteGrants,
};
use liberty_value::Value;
use liberty_wire::actions::{ActionsRequest, ActionsResponse};

use super::decode::{Decoded, decode};
use super::spelling::Spellings;
use crate::admission::RequestBudget;
use crate::admission::store_slot::StoreSlot;
use crate::error::ApiError;
use crate::framework::{GrantResolver, ResolvedCommitAccess};
use crate::routes::data::commit::{WriteEndpoint, commit_error, parse_body};
use crate::telemetry;

/// What `body` asks `author` to run at API `version`. When `pinned_revision`
/// is `Some(rev)`, attaches `if_revision = Some(rev)` to a single discard
/// action (used by own-draft Content MCP discard to close TOCTOU races).
pub(super) async fn asked(
    body: Bytes,
    author: Author,
    version: ApiVersion,
    limits: &WriteLimits,
    selection_memory: EvaluationMemory,
    pinned_revision: Option<Rev>,
) -> Result<(CommitRequest, Spellings), ApiError> {
    let request: ActionsRequest<Value, Value> = parse_body(body, limits).await?;
    let (body, spellings) = match decode(request.actions, version)? {
        Decoded::Document(mut actions, spellings) => {
            if let Some(rev) = pinned_revision {
                pin_discard_revision(&mut actions, rev)?;
            }
            (CommitBody::Actions(ActionBatch::new(actions)), spellings)
        }
        Decoded::Release(actions) if pinned_revision.is_none() => (
            CommitBody::Release(ReleaseBatch::new(actions)),
            Spellings::default(),
        ),
        Decoded::Variant(actions) if pinned_revision.is_none() => (
            CommitBody::Variant(VariantBatch::new(actions)),
            Spellings::default(),
        ),
        _ => {
            return Err(ApiError::internal(
                "pinned discard revision passed for non-document action batch",
            ));
        }
    };
    let request = CommitRequest {
        txn: request.transaction_id.unwrap_or_else(new_transaction_id),
        author,
        body,
        mode: if request.dry_run {
            CommitMode::DryRun
        } else {
            CommitMode::Commit
        },
        // Actions send whole documents and patches as Studio built them.
        array_keys: ArrayKeys::AsSent,
        api_version: version,
        selection_memory,
        // Fail-closed until the handler attaches the dataset's resolved grants.
        write_grants: WriteGrants::deny_all(),
        selection_access: ReadAccess::Nothing,
    };
    Ok((request, spellings))
}

/// Shared `/data/actions` execution step used by both HTTP `POST /data/actions`
/// and MCP Content write tools (`routes/data/content.rs`). One decode, one
/// grant resolution (`ResolvedCommitAccess`), one `Store::commit` path.
#[expect(
    clippy::too_many_arguments,
    reason = "shared execution boundary between HTTP actions handler and MCP content port"
)]
pub(in crate::routes::data) async fn execute(
    grants: &GrantResolver,
    budget: &RequestBudget,
    scope: &DatasetScope,
    identity: &Identity,
    author: Author,
    body: Bytes,
    version: ApiVersion,
    selection_memory: EvaluationMemory,
    timeout: Duration,
    recorder: Option<&dyn telemetry::Recorder>,
    pinned_revision: Option<Rev>,
) -> Result<(ActionsResponse, CommitOutcome), ApiError> {
    let limits = grants.store.write_limits();
    let (mut request, spellings) = asked(
        body,
        author,
        version,
        limits,
        selection_memory,
        pinned_revision,
    )
    .await?;
    let (dataset, access) = {
        let _slot = StoreSlot::take(budget).await?;
        let dataset = grants.store.dataset(scope).await?;
        let access = ResolvedCommitAccess::resolve(grants, &dataset, identity).await?;
        (dataset, access)
    };
    request.write_grants = access.write_grants;
    request.selection_access = access.selection_access;
    let txn = request.txn.clone();
    let documents = matches!(request.body, CommitBody::Actions(_));
    let commit = grants.store.commit(&dataset, request);
    let outcome = match recorder {
        Some(recorder) => telemetry::timed_commit(recorder, commit).await,
        None => commit.await,
    }
    .map_err(|error| {
        let error = spellings.named(error);
        commit_error(error, WriteEndpoint::Actions, Some(&txn), timeout)
    })?;
    // Document actions that changed nothing answer `{}` (oracle
    // `document-actions`); release actions keep their transaction id
    // (oracle `release-lifecycle`).
    let receipt = outcome.receipt();
    let changed = !documents || receipt.results().len() > 0;
    let response = ActionsResponse {
        transaction_id: changed.then(|| receipt.txn().clone()),
    };
    Ok((response, outcome))
}

fn pin_discard_revision(actions: &mut [Action], rev: Rev) -> Result<(), ApiError> {
    match actions {
        [
            Action::Discard { if_revision, .. }
            | Action::Version(VersionAction::Discard { if_revision, .. }),
        ] => {
            *if_revision = Some(rev);
            Ok(())
        }
        _ => Err(ApiError::internal(
            "pinned discard revision requires a single discard action",
        )),
    }
}
