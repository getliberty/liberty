//! Stale staging uploads: deleted after the staging age, and keys whose
//! delete keeps failing never starve the rest.

use std::collections::HashSet;
use std::time::Duration;

use liberty_assets::GcSweeper;
use liberty_core::Limits;

use super::{policy, policy_with_batch, staged, sweep};
use crate::fakes::FakeBlobs;
use crate::fakes::FakeCatalog;

#[tokio::test]
async fn stale_staging_objects_are_deleted_after_staging_max_age() {
    let dir = tempfile::tempdir().expect("temp dir");
    let (blobs, catalog) = (FakeBlobs::file(dir.path()).await, FakeCatalog::default());
    let max_age = Limits::DEFAULT.assets.staging_max_age.get();
    let stale = staged(&blobs, dir.path(), max_age + Duration::from_hours(1)).await;
    let fresh = staged(&blobs, dir.path(), Duration::ZERO).await;
    let report = sweep(&mut GcSweeper::new(blobs.clone(), catalog, policy())).await;
    assert_eq!(report.staging_deleted, 1);
    assert!(!blobs.exists(&stale).await);
    assert!(blobs.exists(&fresh).await);
}

#[tokio::test]
async fn staging_keys_that_keep_failing_do_not_starve_the_rest() {
    let dir = tempfile::tempdir().expect("temp dir");
    let (blobs, catalog) = (FakeBlobs::file(dir.path()).await, FakeCatalog::default());
    let mut keys = Vec::new();
    for _ in 0..3 {
        let key = staged(&blobs, dir.path(), Duration::from_hours(48)).await;
        blobs.fail_deletes_of(&key);
        keys.push(key);
    }
    let mut sweeper = GcSweeper::new(blobs.clone(), catalog, policy_with_batch(2));
    let first = sweep(&mut sweeper).await;
    assert_eq!(first.staging_failures.len(), 2);
    let second = sweep(&mut sweeper).await;
    assert_eq!(
        second.staging_failures.len(),
        1,
        "last sweep's failures are skipped"
    );
    let tried: HashSet<String> = blobs.attempts().into_iter().collect();
    let all: HashSet<String> = keys.iter().map(|key| key.as_str().to_owned()).collect();
    assert_eq!(tried, all, "two sweeps reached every stale key");
}
