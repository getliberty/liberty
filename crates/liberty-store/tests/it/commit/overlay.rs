//! A committed version that deletes its document hides it from the
//! perspectives that stack the version (S13, HUMAN REVIEW): the overlay
//! reads `_system.delete` from the shadow `idx`, which `Store::commit`
//! writes through `documents::shadow` alone; a stale or missing `idx`
//! would keep the document visible. Pushdown on and off.

use liberty_core::Perspective;
use liberty_groq::{DocumentSource as _, ScanRequest};
use liberty_store::{CommitMode, ReadAccess};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::fixture::request;
use crate::query::dataset::{Fixture, with_source};

/// The `_id`s `perspective` presents in a full scan.
async fn ids(fixture: &Fixture, pushdown_on: bool, perspective: &str) -> Vec<String> {
    let store = if pushdown_on {
        &fixture.on
    } else {
        &fixture.off
    };
    let perspective: Perspective = perspective.parse().unwrap();
    with_source(
        store,
        &fixture.dataset,
        &perspective,
        ReadAccess::All,
        |source| {
            let scan = source.scan(&ScanRequest::everything()).unwrap();
            scan.docs
                .map(|doc| doc.unwrap().to_json()["_id"].as_str().unwrap().to_owned())
                .collect()
        },
    )
    .await
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_committed_deleting_version_hides_its_document(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let fixture = Fixture::new(pool, connect).await;
    let mutations = r#"[{"create":{"_id":"a","_type":"t"}},
        {"create":{"_id":"versions.rA.a","_type":"t","_system":{"delete":true}}}]"#;
    let commit = request("t1", mutations, CommitMode::Commit);
    fixture.on.commit(&fixture.dataset, commit).await.unwrap();
    for pushdown_on in [true, false] {
        assert_eq!(
            ids(&fixture, pushdown_on, "drafts").await,
            ["a"],
            "drafts, pushdown {pushdown_on}"
        );
        assert_eq!(
            ids(&fixture, pushdown_on, "rA,drafts").await,
            Vec::<String>::new(),
            "rA,drafts, pushdown {pushdown_on}"
        );
    }
}
