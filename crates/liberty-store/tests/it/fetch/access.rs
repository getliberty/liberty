//! What fetch omits for the caller's access and the dataset's current
//! ACL, read in the same statement as the documents.

use liberty_core::AclMode;
use liberty_store::{ReadAccess, StoreError};
use sqlx::Connection as _;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{expect, request, seeded, summary};
use crate::fixture::{anonymous, scope, store};

/// Ids outside the document id syntax stay in request order and get their
/// reason from the caller's access, like every other id.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn fetch_unnamable_ids_follow_access_and_order(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    let handle = seeded(&store, AclMode::Public, &["a"]).await;
    let ids = ["a..b", "a", "a,b", "-x", "a,b"];
    let run = |access: ReadAccess| {
        let store = &store;
        let scope = &handle.scope;
        async move {
            let fetched = store
                .fetch_in(scope, &request(&ids, false), move |_| access)
                .await
                .unwrap();
            summary(&fetched)
        }
    };
    assert_eq!(
        run(ReadAccess::All).await,
        expect(&[
            ("existence", "a..b"),
            ("found", "a"),
            ("existence", "a,b"),
            ("existence", "-x"),
        ])
    );
    // Anonymous on a public dataset: a dotted id is not readable.
    assert_eq!(
        run(ReadAccess::PublicRootIds).await,
        expect(&[
            ("permission", "a..b"),
            ("found", "a"),
            ("existence", "a,b"),
            ("existence", "-x"),
        ])
    );
    // Anonymous on a private dataset: nothing is readable.
    assert_eq!(
        run(ReadAccess::Nothing).await,
        expect(&[
            ("permission", "a..b"),
            ("permission", "a"),
            ("permission", "a,b"),
            ("permission", "-x"),
        ])
    );
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn fetch_public_access_omits_dotted_ids_with_permission(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    let handle = seeded(&store, AclMode::Public, &["a", "drafts.a", "versions.r1.a"]).await;
    let ids = ["drafts.a", "a", "drafts.x"];
    let public = store
        .fetch_in(&handle.scope, &request(&ids, true), |_| {
            ReadAccess::PublicRootIds
        })
        .await
        .unwrap();
    // Requested dotted ids are `permission` whether or not they exist;
    // unrequested variants are left out without a trace.
    assert_eq!(
        summary(&public),
        expect(&[
            ("permission", "drafts.a"),
            ("found", "a"),
            ("permission", "drafts.x")
        ])
    );
    let nothing = store
        .fetch_in(&handle.scope, &request(&ids, true), |_| ReadAccess::Nothing)
        .await
        .unwrap();
    assert_eq!(
        summary(&nothing),
        expect(&[
            ("permission", "drafts.a"),
            ("permission", "a"),
            ("permission", "drafts.x")
        ])
    );
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn fetch_in_reads_the_current_acl_in_the_same_statement(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    let handle = seeded(&store, AclMode::Public, &["a"]).await;
    let req = request(&["a"], false);
    let open = store
        .fetch_in(&handle.scope, &req, anonymous)
        .await
        .unwrap();
    assert_eq!(summary(&open), expect(&[("found", "a")]));

    let mut conn = sqlx::PgConnection::connect_with(&connect).await.unwrap();
    sqlx::query("UPDATE datasets SET acl_mode = 'private'")
        .execute(&mut conn)
        .await
        .unwrap();
    let closed = store
        .fetch_in(&handle.scope, &req, anonymous)
        .await
        .unwrap();
    assert_eq!(summary(&closed), expect(&[("permission", "a")]));

    let missing = scope("p1", "nope");
    assert!(matches!(
        store.fetch_in(&missing, &req, anonymous).await,
        Err(StoreError::DatasetNotFound(s)) if s == missing
    ));
    assert!(matches!(
        store.fetch_in(&scope("p404", "d1"), &req, anonymous).await,
        Err(StoreError::ProjectNotFound)
    ));

    // A deleted dataset is not served: the statement reads `live_datasets`.
    sqlx::query("UPDATE datasets SET deleted_at = now()")
        .execute(&mut conn)
        .await
        .unwrap();
    assert!(matches!(
        store.fetch_in(&handle.scope, &req, anonymous).await,
        Err(StoreError::DatasetNotFound(s)) if s == handle.scope
    ));
}
