//! Scheduled-release version write guard tests.

use liberty_core::Timestamp;
use liberty_mutate::ReleaseAction;
use liberty_store::{CommitError, InvalidWrite};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use time::Duration;

use super::super::fixture::ReleaseLake;

fn future_timestamp() -> Timestamp {
    Timestamp::try_from(time::OffsetDateTime::now_utc() + Duration::hours(1)).unwrap()
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn scheduled_release_versions_reject_writes(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = ReleaseLake::new(pool, &connect).await;
    lake.release(
        "t-create",
        vec![ReleaseAction::Create {
            release: "r1".parse().unwrap(),
            metadata: None,
        }],
    )
    .await
    .unwrap();
    lake.mutate(
        "t-v1",
        r#"[{"create":{"_id":"versions.r1.a","_type":"post","title":"v1"}}]"#,
    )
    .await
    .unwrap();
    lake.release(
        "t-schedule",
        vec![ReleaseAction::Schedule {
            release: "r1".parse().unwrap(),
            publish_at: future_timestamp(),
        }],
    )
    .await
    .unwrap();

    // Patching an existing version in the scheduled release is rejected.
    let err = lake
        .mutate(
            "t-patch-locked",
            r#"[{"patch":{"id":"versions.r1.a","set":{"title":"nope"}}}]"#,
        )
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            CommitError::Invalid(InvalidWrite::ScheduledReleaseVersion { ref release, .. })
                if release.as_str() == "r1"
        ),
        "expected ScheduledReleaseVersion on patch, got {err:?}"
    );

    // Creating a new version in the scheduled release is rejected.
    let err = lake
        .mutate(
            "t-create-locked",
            r#"[{"create":{"_id":"versions.r1.b","_type":"post","title":"nope"}}]"#,
        )
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            CommitError::Invalid(InvalidWrite::ScheduledReleaseVersion { ref release, .. })
                if release.as_str() == "r1"
        ),
        "expected ScheduledReleaseVersion on create, got {err:?}"
    );

    // Deleting a version in the scheduled release is rejected.
    let err = lake
        .mutate("t-del-locked", r#"[{"delete":{"id":"versions.r1.a"}}]"#)
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            CommitError::Invalid(InvalidWrite::ScheduledReleaseVersion { ref release, .. })
                if release.as_str() == "r1"
        ),
        "expected ScheduledReleaseVersion on delete, got {err:?}"
    );

    // Unrelated documents can still be written freely.
    lake.mutate(
        "t-unrelated",
        r#"[{"create":{"_id":"other","_type":"post","title":"ok"}}]"#,
    )
    .await
    .unwrap();

    // Unscheduling lifts the lock so version edits succeed again.
    lake.release(
        "t-unschedule",
        vec![ReleaseAction::Unschedule {
            release: "r1".parse().unwrap(),
            if_revision: None,
        }],
    )
    .await
    .unwrap();
    lake.mutate(
        "t-patch-unlocked",
        r#"[{"patch":{"id":"versions.r1.a","set":{"title":"updated"}}}]"#,
    )
    .await
    .unwrap();
}
