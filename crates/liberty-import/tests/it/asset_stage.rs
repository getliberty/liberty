//! The asset stage's failures (missing from the archive, id mismatch) and
//! `--rehash-mismatched-assets` (plan M6-I1, Q5).

mod memory;

use liberty_import::{AssetFailureReason, Error, FailingAssets, ImportStatus, MismatchedAssets};
use liberty_store::ImportMode;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::support::{Export, env, options, sha1_of};

#[sqlx::test(migrations = false)]
async fn failing_asset_fails_the_import_unless_allowed(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = env(pool, connect).await;
    let missing_sha = sha1_of(b"never exported");
    let lying_sha = sha1_of(b"the bytes the export named");
    let docs = [json!({"_id": "a", "_type": "t",
        "gone": {"_sanityAsset": format!("file@file://./files/{missing_sha}.pdf")}})];
    let export = Export::new(&docs.map(|d| d.to_string())).asset(
        "files",
        &format!("{lying_sha}.txt"),
        b"other bytes",
    );
    let report = env.import(export.path(), &options()).await.unwrap();
    assert_eq!(report.status, ImportStatus::Failed, "{report}");
    assert_eq!(report.assets.failed.total, 2, "{report}");
    let reasons: Vec<_> = report
        .assets
        .failed
        .first
        .iter()
        .map(|f| (f.asset.to_string(), &f.reason))
        .collect();
    assert!(
        reasons
            .iter()
            .any(|(id, reason)| id == &format!("file-{missing_sha}-pdf")
                && matches!(reason, AssetFailureReason::Missing)),
        "{reasons:?}"
    );
    assert!(
        reasons
            .iter()
            .any(|(id, reason)| id == &format!("file-{lying_sha}-txt")
                && matches!(reason, AssetFailureReason::IdMismatch { .. })),
        "{reasons:?}"
    );
    assert!(
        env.body(&format!("file-{lying_sha}-txt")).await.is_none(),
        "nothing written for it"
    );

    let other = crate::support::dataset(&env.store, "allowed").await;
    let mut opts = options();
    opts.failing_assets = FailingAssets::Allow;
    let report = env.import_into(&other, export.path(), &opts).await.unwrap();
    assert_eq!(report.status, ImportStatus::Complete, "{report}");
    assert_eq!(report.assets.failed.total, 2, "still reported");
}

#[sqlx::test(migrations = false)]
async fn rehash_rewrites_references_inside_the_import(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = env(pool, connect).await;
    let named = sha1_of(b"the bytes the export named");
    let docs = [
        json!({"_id": "a", "_type": "t",
            "doc": {"_sanityAsset": format!("file@file://./files/{named}.txt")}}),
        json!({"_id": "b", "_type": "t",
            "attachment": {"_type": "reference", "_ref": format!("file-{named}-txt")}}),
    ];
    let export = Export::new(&docs.map(|d| d.to_string()))
        .assets_json(
            &json!({format!("file-{named}"): {"originalFilename": "notes.txt"}}).to_string(),
        )
        .asset("files", &format!("{named}.txt"), b"sanitized bytes");
    let mut opts = options();
    opts.mismatched_assets = MismatchedAssets::Rehash;
    let report = env.import(export.path(), &opts).await.unwrap();
    assert_eq!(report.status, ImportStatus::Complete, "{report}");
    assert_eq!(report.assets.rehashed.total, 1, "{report}");
    let rehashed = &report.assets.rehashed.first[0];
    assert_eq!(rehashed.expected.to_string(), format!("file-{named}-txt"));
    let computed = rehashed.computed.to_string();
    assert_eq!(
        computed,
        format!("file-{}-txt", sha1_of(b"sanitized bytes"))
    );
    let a = env.body("a").await.unwrap();
    assert_eq!(a["doc"]["asset"]["_ref"], computed.as_str());
    let b = env.body("b").await.unwrap();
    assert_eq!(b["attachment"]["_ref"], computed.as_str());
    let stored = env
        .body(&computed)
        .await
        .expect("stored under the id of its bytes");
    assert!(
        stored.get("originalFilename").is_none(),
        "fields keyed to another digest must never be attached to these bytes"
    );
    assert_eq!(
        env.transactions_of("a").await,
        1,
        "the document is written once"
    );
}

#[sqlx::test(migrations = false)]
async fn rehash_keeps_the_id_of_matching_bytes(pool: PgPoolOptions, connect: PgConnectOptions) {
    let env = env(pool, connect).await;
    let bytes = b"%PDF-1.4 a manual";
    let sha = sha1_of(bytes);
    let docs = [json!({"_id": "a", "_type": "t",
        "doc": {"_sanityAsset": format!("file@file://./files/{sha}.pdf")}})];
    let export = Export::new(&docs.map(|d| d.to_string()))
        .assets_json(&json!({format!("file-{sha}"): {"originalFilename": "Manual"}}).to_string())
        .asset("files", &format!("{sha}.pdf"), bytes);
    let mut opts = options();
    opts.mismatched_assets = MismatchedAssets::Rehash;
    let report = env.import(export.path(), &opts).await.unwrap();
    assert_eq!(report.status, ImportStatus::Complete, "{report}");
    assert_eq!(report.assets.rehashed.total, 0, "{report}");
    let id = format!("file-{sha}-pdf");
    assert_eq!(
        env.body("a").await.unwrap()["doc"]["asset"]["_ref"],
        id.as_str()
    );
    let asset = env.body(&id).await.expect("stored under the export's id");
    assert_eq!(asset["extension"], "pdf");
    assert_eq!(asset["originalFilename"], "Manual");
}

#[sqlx::test(migrations = false)]
async fn missing_mode_uploads_only_assets_of_written_documents(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = env(pool, connect).await;
    let kept = sha1_of(b"kept bytes");
    let added = sha1_of(b"added bytes");
    let pointer = |sha: &str| json!({"_sanityAsset": format!("file@file://./files/{sha}.txt")});
    let first = Export::new(&[json!({"_id": "kept", "_type": "t"}).to_string()]);
    env.import(first.path(), &options()).await.unwrap();

    let docs = [
        json!({"_id": "kept", "_type": "t", "doc": pointer(&kept)}),
        json!({"_id": "added", "_type": "t", "doc": pointer(&added)}),
    ];
    let export = Export::new(&docs.map(|d| d.to_string()))
        .asset("files", &format!("{kept}.txt"), b"kept bytes")
        .asset("files", &format!("{added}.txt"), b"added bytes");
    let mut opts = options();
    opts.mode = ImportMode::CreateIfNotExists;
    let report = env.import(export.path(), &opts).await.unwrap();
    assert_eq!(report.status, ImportStatus::Complete, "{report}");
    assert_eq!(
        (report.assets.created, report.assets.not_referenced),
        (1, 1),
        "{report}"
    );
    assert!(env.body(&format!("file-{added}-txt")).await.is_some());
    assert!(
        env.body(&format!("file-{kept}-txt")).await.is_none(),
        "only a document that already existed points at it (the CLI's `--missing`)"
    );
}

#[sqlx::test(migrations = false)]
async fn rehashed_assets_are_capped(pool: PgPoolOptions, connect: PgConnectOptions) {
    let env = env(pool, connect).await;
    let export = Export::new(&[json!({"_id": "a", "_type": "t"}).to_string()])
        .asset("files", &format!("{}.txt", sha1_of(b"one")), b"not one")
        .asset("files", &format!("{}.txt", sha1_of(b"two")), b"not two");
    let mut opts = options();
    opts.mismatched_assets = MismatchedAssets::Rehash;
    opts.limits.max_rehashed_assets = 1;
    let refused = env.import(export.path(), &opts).await.unwrap_err();
    assert!(
        matches!(&refused, Error::Interrupted { source, .. }
            if matches!(**source, Error::TooManyRehashedAssets { limit: 1 })),
        "{refused}"
    );
    assert!(env.body("a").await.is_none(), "refused before any document");
}

#[sqlx::test(migrations = false)]
async fn resume_reports_an_asset_removed_after_its_upload_failed(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = env(pool, connect).await;
    let bytes = b"expected bytes";
    let name = format!("{}.txt", sha1_of(bytes));
    let docs = [json!({"_id": "a", "_type": "t",
        "file": {"_sanityAsset": format!("file@file://./files/{name}")}})
    .to_string()];
    let export = Export::new(&docs).asset("files", &name, b"wrong bytes");
    let refused = env.import(export.path(), &options()).await.unwrap();
    assert_eq!(refused.status, ImportStatus::Failed, "{refused}");
    assert_eq!(refused.assets.failed.total, 1);
    assert!(matches!(
        refused.assets.failed.first[0].reason,
        AssetFailureReason::IdMismatch { .. }
    ));

    let mut resume = options();
    resume.resume = Some(refused.job);
    let absent = Export::new(&docs);
    let missing = env.import(absent.path(), &resume).await.unwrap();
    assert_eq!(missing.status, ImportStatus::Failed, "{missing}");
    assert_eq!(missing.assets.failed.total, 1);
    assert!(matches!(
        missing.assets.failed.first[0].reason,
        AssetFailureReason::Missing
    ));

    let repaired = absent.asset("files", &name, bytes);
    let complete = env.import(repaired.path(), &resume).await.unwrap();
    assert_eq!(complete.status, ImportStatus::Complete, "{complete}");
    assert_eq!(complete.assets.failed.total, 0);
    assert_eq!(env.transactions_of("a").await, 1);
}
