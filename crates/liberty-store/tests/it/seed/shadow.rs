//! Offline snapshots run even on a database with no Liberty tables.

use liberty_store::StoreError;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::fixture::store;

#[sqlx::test(migrations = false)]
async fn replay_is_private_and_disappears_on_finish(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool.max_connections(2), &connect);
    let mut left = store.shadow_rehearsal().await.unwrap();
    let mut right = store.shadow_rehearsal().await.unwrap();
    let transaction = "second".parse().unwrap();
    assert!(left.claim_transaction(&transaction).await.unwrap());
    assert!(!left.claim_transaction(&transaction).await.unwrap());
    assert!(right.claim_transaction(&transaction).await.unwrap());
    let id = "a".parse().unwrap();
    let before = json!({"_id":"a","_rev":"before","data":[1,2]});
    let after = json!({"_id":"a","_rev":"after","data":[1,2]});
    let other = json!({"_id":"b","data":null});
    left.insert(&[before.clone(), other.clone()]).await.unwrap();
    assert_eq!(left.document(&id).await.unwrap(), Some(before.clone()));
    assert_eq!(right.document(&id).await.unwrap(), None);
    right.replace(&id, Some(&before)).await.unwrap();
    left.replace(&id, Some(&after)).await.unwrap();
    assert_eq!(right.document(&id).await.unwrap(), Some(before));
    right.replace(&id, None).await.unwrap();
    assert_eq!(right.document(&id).await.unwrap(), None);
    assert!(left.compare(&[other, after]).await.unwrap());
    assert_eq!(left.finish().await.unwrap(), 0);
    let mut next = store.shadow_rehearsal().await.unwrap();
    assert_eq!(next.document(&id).await.unwrap(), None);
    assert_eq!(next.finish().await.unwrap(), 0);
    assert_eq!(right.finish().await.unwrap(), 0);
}

#[sqlx::test(migrations = false)]
async fn compare_checks_every_field_and_counts_each_id_once(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    let mut snapshot = store.shadow_rehearsal().await.unwrap();
    let a = json!({"_id":"a","_rev":"r","data":[1,2]});
    let b = json!({"_id":"b","data":null});
    snapshot.insert(&[a.clone(), b]).await.unwrap();
    assert!(snapshot.compare(&[]).await.unwrap());
    for wrong in [
        json!({"_id":"a","_rev":"new","data":[1,2]}),
        json!({"_id":"a","_rev":"r","data":[2,1]}),
        json!({"_id":"b"}),
        json!({"_id":"missing"}),
    ] {
        assert!(!snapshot.compare(&[wrong]).await.unwrap());
    }
    assert!(snapshot.compare(std::slice::from_ref(&a)).await.unwrap());
    assert!(!snapshot.compare(&[a]).await.unwrap());
    assert_eq!(snapshot.finish().await.unwrap(), 1);
}

#[sqlx::test(migrations = false)]
async fn duplicate_ids_fail_within_a_page_and_across_pages(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool.max_connections(1), &connect);
    let a = json!({"_id":"sensitive-id"});
    let mut snapshot = store.shadow_rehearsal().await.unwrap();
    snapshot.insert(std::slice::from_ref(&a)).await.unwrap();
    assert!(!snapshot.compare(&[a.clone(), a.clone()]).await.unwrap());
    drop(snapshot);
    for preload in [false, true] {
        let mut next = store.shadow_rehearsal().await.unwrap();
        let docs = [a.clone(), a.clone()];
        let at = usize::from(preload);
        next.insert(&docs[..at]).await.unwrap();
        let error = next.insert(&docs[at..]).await.unwrap_err();
        assert!(
            matches!(error, StoreError::InvalidDocument { .. }),
            "{error:?}"
        );
        assert!(!format!("{error:?}").contains("sensitive-id"));
    }
}

#[sqlx::test(migrations = false)]
async fn cursor_registry_is_private_and_independent_of_transaction_ids(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool.max_connections(1), &connect);
    let id = "shared".parse().unwrap();
    let cursors = [String::from("shared"), "long".repeat(4096)];
    let mut snapshot = store.shadow_rehearsal().await.unwrap();
    assert!(snapshot.claim_group(&id, &cursors).await.unwrap());
    assert!(!snapshot.claim_transaction(&id).await.unwrap());
    let other = "other".parse().unwrap();
    assert!(!snapshot.claim_group(&other, &cursors[1..]).await.unwrap());
    drop(snapshot);

    let mut fresh = store.shadow_rehearsal().await.unwrap();
    assert!(fresh.claim_group(&id, &cursors).await.unwrap());
    let repeated = [String::from("duplicate"), String::from("duplicate")];
    assert!(!fresh.claim_group(&other, &repeated).await.unwrap());
}
