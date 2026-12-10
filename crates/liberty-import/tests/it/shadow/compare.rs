//! Import comparison operates on raw content NDJSON and retains JSONB precision.

use std::fs;

use liberty_core::ImportLimits;
use liberty_import::{ShadowError, compare_import};
use liberty_store::Store;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::support;

const SOURCE: &str = r#"{"_id":"private-id","_type":"post","_rev":"abc","value":9007199254740993.0,"_updatedAt":"2026-01-01T00:00:00Z","order":[1,2]}"#;
const DRAFT: &str = r#"{"_id":"drafts.private-id","_type":"post","_rev":"abc"}"#;

async fn compare(
    store: &Store,
    source: &str,
    target: &str,
    limits: ImportLimits,
) -> Result<u64, ShadowError> {
    let dir = tempfile::tempdir().unwrap();
    let source_path = dir.path().join("private-source");
    let target_path = dir.path().join("private-target");
    fs::write(&source_path, source).unwrap();
    fs::write(&target_path, target).unwrap();
    compare_import(store, &source_path, &target_path, limits).await
}

#[sqlx::test(migrations = false)]
async fn import_compare_matches_by_id_once_across_batches(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = support::store(pool, &connect).await;
    let both = format!("{SOURCE}\r\n{DRAFT}\n");
    let reversed = format!("{DRAFT}\n{SOURCE}")
        .replace("abc", "new")
        .replace(".0,", ",");
    let duplicate = format!("{SOURCE}\n{SOURCE}");
    for pipeline_bytes in [1, ImportLimits::DEFAULT.pipeline_bytes] {
        let limits = ImportLimits {
            pipeline_bytes,
            ..ImportLimits::DEFAULT
        };
        assert_eq!(compare(&store, &both, &reversed, limits).await.unwrap(), 2);
        for (source, target) in [
            ("", ""),
            ("", SOURCE),
            (SOURCE, ""),
            (&both, SOURCE),
            (SOURCE, &both),
            (&duplicate, SOURCE),
            (SOURCE, &duplicate),
            (&both, &duplicate),
        ] {
            let error = compare(&store, source, target, limits).await.unwrap_err();
            assert!(!format!("{error:?}").contains("private"));
        }
    }
}

#[sqlx::test(migrations = false)]
async fn import_compare_preserves_exact_values(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = support::store(pool, &connect).await;
    for target in [
        SOURCE.replace("993.0", "992.0"),
        SOURCE.replace("993.0", "993.00000000000000001"),
        SOURCE.replace("2026", "2025"),
        SOURCE.replace("[1,2]", "[2,1]"),
        SOURCE.replace("post", "page"),
        SOURCE.replace("private-id", "drafts.private-id"),
    ] {
        let error = compare(&store, SOURCE, &target, ImportLimits::DEFAULT)
            .await
            .unwrap_err();
        assert!(matches!(error, ShadowError::Mismatch { .. }), "{error}");
    }
}

#[sqlx::test(migrations = false)]
async fn import_compare_refuses_invalid_or_out_of_scope_records(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = support::store(pool, &connect).await;
    for invalid in [
        DRAFT.replace("abc", ""),
        DRAFT.replace(r#","_rev":"abc""#, ""),
        DRAFT.replace("drafts.private-id", "private id"),
        // `_type` follows `DocumentType`, every write path's rule: empty is
        // refused, whitespace is a name like any other.
        DRAFT.replace("post", ""),
        DRAFT.replace("post", "sanity.imageAsset"),
        DRAFT.replace("post", "sanity.fileAsset"),
        DRAFT.replace("drafts.private-id", "_.groups.private"),
        DRAFT.replace("drafts.private-id", "_.releases.private"),
        DRAFT.replace("drafts.private-id", "_.private"),
        DRAFT.replace('}', r#","_rev":"abc"}"#),
        DRAFT.replace('}', r#","a":0,"a":0}"#),
        DRAFT.replace('}', r#","x":[{"private":1,"priv\u0061te":2}]}"#),
        DRAFT.replace('}', r#","private":falsee}"#),
        r#"["private-id","abc","post"]"#.to_owned(),
    ] {
        let error = compare(&store, &invalid, &invalid, ImportLimits::DEFAULT)
            .await
            .unwrap_err();
        assert!(!format!("{error:?}").contains("private"));
    }

    let invalid_type = DRAFT.replace("post", r"post\u0000");
    assert!(matches!(
        compare(&store, &invalid_type, DRAFT, ImportLimits::DEFAULT).await,
        Err(ShadowError::Document { line: 1, .. })
    ));

    // Removing _rev unconditionally on either side would produce a false match.
    let no_rev = DRAFT.replace(r#","_rev":"abc""#, "");
    for (source, target) in [(DRAFT, no_rev.as_str()), (no_rev.as_str(), DRAFT)] {
        assert!(matches!(
            compare(&store, source, target, ImportLimits::DEFAULT).await,
            Err(ShadowError::Document { .. })
        ));
    }
}

#[sqlx::test(migrations = false)]
async fn import_compare_requires_bounded_regular_files(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = support::store(pool, &connect).await;
    let limits = ImportLimits {
        max_document_bytes: (DRAFT.len() - 1) as u64,
        ..ImportLimits::DEFAULT
    };
    assert!(matches!(
        compare(&store, DRAFT, DRAFT, limits).await,
        Err(ShadowError::Input { .. })
    ));
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("data.ndjson");
    fs::write(&path, SOURCE).unwrap();
    for (source, target) in [(dir.path(), path.as_path()), (path.as_path(), dir.path())] {
        assert!(matches!(
            compare_import(&store, source, target, ImportLimits::DEFAULT).await,
            Err(ShadowError::Input { .. })
        ));
    }
}
