//! The typed `ImportReport` and how it prints: what failed, where, and
//! what to run next.

use liberty_import::{AssetFailureReason, ImportStatus};
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::support::{Export, env, options, sha1_of};

#[sqlx::test(migrations = false)]
async fn report_is_typed_and_printed_with_next_steps(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = env(pool, connect).await;
    let missing = sha1_of(b"skipped at export");
    let docs = [
        json!({"_id": "a", "_type": "t",
            "doc": {"_sanityAsset": format!("file@file://./files/{missing}.pdf")}}),
        json!({"_id": "_.groups.x", "_type": "system.group"}),
        json!({"_id": "_.retention.x", "_type": "system.retention"}),
    ];
    let export = Export::new(&docs.map(|d| d.to_string()));
    let report = env.import(export.path(), &options()).await.unwrap();

    assert_eq!(report.status, ImportStatus::Failed);
    assert!(!report.status.is_success());
    assert_eq!(report.dataset.to_string(), env.ds.scope.to_string());
    assert_eq!(report.documents.written, 1);
    let failure = &report.assets.failed.first[0];
    assert_eq!(failure.asset.to_string(), format!("file-{missing}-pdf"));
    assert_eq!(failure.reason, AssetFailureReason::Missing);

    let printed = report.to_string();
    let job = report.job.to_string();
    for needle in [
        format!("file-{missing}-pdf"),
        format!("files/{missing}.pdf"),
        "missing from the archive".to_owned(),
        "_.retention: 1".to_owned(),
        "system.group documents not imported".to_owned(),
        format!("--resume {job}"),
        "--allow-failing-assets".to_owned(),
    ] {
        assert!(
            printed.contains(&needle),
            "`{needle}` missing from:\n{printed}"
        );
    }

    let other = crate::support::dataset(&env.store, "clean").await;
    let clean = Export::new(&[json!({"_id": "b", "_type": "t"}).to_string()]);
    let report = env
        .import_into(&other, clean.path(), &options())
        .await
        .unwrap();
    assert!(report.status.is_success());
    let printed = report.to_string();
    assert!(printed.contains("1 written"), "{printed}");
    assert!(
        !printed.contains("--resume"),
        "a complete import needs no next step:\n{printed}"
    );
}

#[sqlx::test(migrations = false)]
async fn the_report_states_the_access_mode(pool: PgPoolOptions, connect: PgConnectOptions) {
    use liberty_import::{TargetAcl, prepare_dataset};

    let env = env(pool, connect).await;
    let mut scope = env.ds.scope.clone();
    scope.dataset = "private".parse().unwrap();
    let private = prepare_dataset(&env.store, &scope, TargetAcl::Unspecified, None)
        .await
        .unwrap();
    let export = Export::new(&[json!({"_id": "a", "_type": "t"}).to_string()]);
    for ds in [&env.ds, &private.handle] {
        let report = env
            .import_into(ds, export.path(), &options())
            .await
            .unwrap();
        assert_eq!(report.acl_mode, ds.acl_mode);
        let expected = format!("access mode: {}", ds.acl_mode);
        let printed = report.to_string();
        assert_eq!(printed.lines().nth(1), Some(expected.as_str()), "{printed}");
    }
}

#[sqlx::test(migrations = false)]
async fn scheduled_definition_is_a_preflight_blocker_even_after_other_definitions(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let mut docs: Vec<_> = (0..100)
        .map(|index| {
            let id = format!("_.releases.ready{index}");
            json!({"_id": id, "_type": "system.release", "state": "active"}).to_string()
        })
        .collect();
    docs.extend(
        [
            json!({"_id": "_.variants.test", "_type": "system.variant", "state": "scheduled"}),
            json!({"_id": "versions.launch.guide", "_type": "article", "title": "Ready"}),
            json!({
                "_id": "_.releases.launch", "_type": "system.release", "name": "launch",
                "state": "scheduled", "publishAt": "2099-01-01T00:00:00.000Z"
            }),
        ]
        .map(|doc| doc.to_string()),
    );
    let export = Export::new(&docs);
    let reader = liberty_import::ArchiveReader::open(export.path(), options().limits).unwrap();
    let check = liberty_import::check_archive(reader, &[]).await.unwrap();
    assert!(check.has_blockers());
    let definitions = &check.system_documents.definitions_not_imported;
    assert_eq!(definitions.total, 102);
    assert!(
        !definitions
            .first
            .contains(&"_.releases.launch".parse().unwrap())
    );
    let printed = check.to_string();
    assert!(
        printed.contains("scheduled releases: 1, first: _.releases.launch"),
        "{printed}"
    );

    let env = env(pool, connect).await;
    let report = env.import(export.path(), &options()).await.unwrap();
    assert_eq!(report.status, ImportStatus::Failed);
    assert_eq!(report.system_documents, check.system_documents);
    assert_eq!(report.documents.written, 1);
    assert!(env.body("_.releases.launch").await.is_none());
    assert_eq!(
        env.body("versions.launch.guide").await.unwrap()["title"],
        "Ready"
    );
    let mut resume = options();
    resume.resume = Some(report.job);
    let retry = env.import(export.path(), &resume).await.unwrap();
    assert_eq!(retry.status, ImportStatus::Failed);
    assert_eq!(retry.system_documents, check.system_documents);
    assert_eq!(retry.documents.already_committed, 1);
    assert_eq!(retry.documents.written, 0);
}
