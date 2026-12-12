//! Fetch authorized documents within one store slot and serialize the
//! response, charging its exact bytes before the slot goes
//! (`admission::store_slot::written_reply`).

use liberty_auth::Identity;
use liberty_core::DatasetScope;
use liberty_store::{FetchRequest, Fetched, OmitReason as StoreOmitReason, RequestedId};
use liberty_wire::{DocParams, DocResponse, OmitReason, Omitted};
use serde_json::value::RawValue;

use crate::admission::RequestBudget;
use crate::admission::result_memory::HeldJson;
use crate::admission::store_slot::written_reply;
use crate::error::{ApiError, BadRequestKind};
use crate::framework::{GrantLookup, GrantResolver, ResolvedReadAccess};
use crate::telemetry::TenantProof;

/// Read a size-checked list of IDs under the identity resolved for this
/// project. The caller retains the result lease and the proof of access.
pub(in crate::routes::data) async fn fetch(
    grants: &GrantResolver,
    scope: &DatasetScope,
    identity: &Identity,
    ids: Vec<RequestedId>,
    params: &DocParams,
    budget: &RequestBudget,
) -> Result<(HeldJson, TenantProof), ApiError> {
    let proof = TenantProof::default();
    let request = FetchRequest {
        ids,
        include_all_versions: params.include_all_versions,
    };
    let (request, proof_ref) = (&request, &proof);
    // Under a store slot each time it runs: once, or again after waiting
    // for its result memory holding nothing.
    let held = written_reply(budget, move || async move {
        let access =
            ResolvedReadAccess::resolve(GrantLookup::Reserved(grants), scope, identity).await?;
        let fetched = grants
            .store
            .fetch_in(scope, request, |acl| proof_ref.read(access.for_acl(acl)))
            .await?;
        encode(&fetched, params, budget)
    })
    .await?;
    Ok((held, proof))
}

/// Map omissions in request order and serialize at most one result share.
fn encode(
    fetched: &[Fetched],
    params: &DocParams,
    budget: &RequestBudget,
) -> Result<String, ApiError> {
    let mut documents = (!params.exclude_content).then(|| Vec::with_capacity(fetched.len()));
    let mut omitted = Vec::new();
    for entry in fetched {
        match entry {
            Fetched::Found { body, .. } => {
                if let Some(documents) = &mut documents {
                    documents.push(body.as_raw());
                }
            }
            Fetched::Omitted { id, reason } => omitted.push(Omitted {
                id: id.clone(),
                reason: match reason {
                    StoreOmitReason::Existence => OmitReason::Existence,
                    StoreOmitReason::Permission => OmitReason::Permission,
                },
            }),
        }
    }
    let response: DocResponse<&RawValue> = DocResponse {
        ms: budget.elapsed_ms(),
        documents,
        omitted,
    };
    budget.compact_json(&response, || ApiError::BadRequest {
        kind: BadRequestKind::Validation,
        description: "Documents exceed the response size limit".to_owned(),
    })
}
