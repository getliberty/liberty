//! Shared release commit helper for release activity events integration tests.

use liberty_core::{EvaluationMemory, api_version};
use liberty_mutate::{ArrayKeys, ReleaseAction};
use liberty_store::{
    Author, CommitBody, CommitMode, CommitRequest, DatasetHandle, ReadAccess, ReleaseBatch, Store,
    WriteGrants,
};

pub(super) const BASE: &str = "/v2025-02-19/data/history/d1/events/releases";

pub(super) async fn commit_release(
    st: &Store,
    ds: &DatasetHandle,
    txn: &str,
    author: &str,
    action: ReleaseAction,
) {
    let req = CommitRequest {
        txn: txn.parse().unwrap(),
        author: Author::new(author),
        body: CommitBody::Release(ReleaseBatch::new(vec![action])),
        mode: CommitMode::Commit,
        array_keys: ArrayKeys::AsSent,
        api_version: api_version!(2025, 2, 19),
        selection_memory: EvaluationMemory::DEFAULT,
        write_grants: WriteGrants::allow_all(),
        selection_access: ReadAccess::All,
    };
    st.commit(ds, req).await.unwrap();
}
