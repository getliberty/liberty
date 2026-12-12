//! [`TenantProof`]: the positive proof the tenant rule admits a pair on
//! (plan 2026-12-04-observability §3). A 2xx alone proves nothing: the
//! dataset ping answers any name, a listener on a dataset the caller may
//! not read answers 200 with a `channelError`, an anonymous ACL read
//! answers `[]`. So a pair is admitted only when the handler that looked
//! the dataset up says so, by putting [`TenantProven`] into its response's
//! extensions (never sent to the client): the store resolved the dataset
//! and the caller may read something in it, or a write to it committed.
//!
//! Handlers that give the proof today: `/data/query` and `/data/doc` (both
//! routes each), `/data/mutate` and `/data/actions`. Every other endpoint
//! records its tenant only once a pair is admitted. Human review: tenant
//! cardinality.

use std::sync::atomic::{AtomicBool, Ordering};

use axum::response::Response;
use liberty_store::ReadAccess;

/// The response extension that proves the request's (project, dataset)
/// pair exists and the caller may use it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TenantProven;

/// What a read handler learns while the store resolves its dataset: set
/// from the store's `access_for` hook, which runs only once the dataset is
/// found, then put on the response by [`TenantProof::mark`].
#[derive(Debug, Default)]
pub(crate) struct TenantProof(AtomicBool);

impl TenantProof {
    /// `access`, the caller's access to the dataset the store just
    /// resolved, noted as proof when it lets the caller read anything
    /// (not [`ReadAccess::Nothing`], not a deny-all grant).
    pub(crate) fn read(&self, access: ReadAccess) -> ReadAccess {
        if reads_anything(&access) {
            self.0.store(true, Ordering::Relaxed);
        }
        access
    }

    /// `response`, carrying [`TenantProven`] when a read was noted.
    pub(crate) fn mark(&self, response: Response) -> Response {
        if self.0.load(Ordering::Relaxed) {
            proven_by_commit(response)
        } else {
            response
        }
    }
}

/// `response` to a write that committed: the dataset was resolved and the
/// caller's grants allowed the write, so it carries [`TenantProven`].
pub(crate) fn proven_by_commit(mut response: Response) -> Response {
    response.extensions_mut().insert(TenantProven);
    response
}

/// Whether `access` lets its caller read any document.
fn reads_anything(access: &ReadAccess) -> bool {
    match access {
        ReadAccess::All | ReadAccess::PublicRootIds => true,
        ReadAccess::Nothing => false,
        ReadAccess::Granted(grant) => !grant.is_deny_all(),
    }
}

#[cfg(test)]
mod tests {
    use axum::response::IntoResponse as _;
    use http::StatusCode;
    use liberty_store::{ReadAccess, ReadGrant};

    use super::{TenantProof, TenantProven};

    fn marked(accesses: Vec<ReadAccess>) -> bool {
        let proof = TenantProof::default();
        for access in accesses {
            proof.read(access);
        }
        let response = proof.mark(StatusCode::OK.into_response());
        response.extensions().get::<TenantProven>().is_some()
    }

    #[test]
    fn only_access_that_reads_something_proves_the_tenant() {
        assert!(marked(vec![ReadAccess::All]));
        assert!(marked(vec![ReadAccess::PublicRootIds]));
        assert!(!marked(vec![ReadAccess::Nothing]));
        assert!(!marked(vec![ReadAccess::Granted(ReadGrant::deny_all())]));
        assert!(!marked(vec![]));
    }
}
