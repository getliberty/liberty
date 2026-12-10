//! Offline inventory checks must distinguish a local archive pointer from a
//! reference to an asset that might already exist in some dataset.

use std::io::Cursor;

use liberty_import::{ArchiveReader, Error, check_archive};
use serde_json::json;
use tar::EntryType;

use super::fixtures::{build_tar, default_limits, drain, gzip_bytes, img_id, mp4_id, pdf_id};
use crate::support::sha1_of;

#[tokio::test]
async fn missing_local_files_are_blockers_in_first_reference_order() {
    let image = format!("image@file://./images/{}", img_id().file_name());
    let file = format!("file@file://./files/{}", pdf_id().file_name());
    let docs = [
        json!({"_id":"a", "_type":"post", "hero":{"_sanityAsset":image}}),
        json!({
            "_id":"b", "_type":"post",
            "shared":{"_sanityAsset":image}, "pdf":{"_sanityAsset":file}
        }),
    ]
    .map(|doc| doc.to_string())
    .join("\n");
    let reader = ArchiveReader::from_reader(Cursor::new(docs), default_limits());
    let check = check_archive(reader, &[]).await.unwrap();
    assert!(check.has_blockers(), "{check}");
    assert_eq!(check.missing_assets.first, [img_id(), pdf_id()]);
    let expected = format!(
        "missing local asset files: 2, first: {} {}",
        img_id(),
        pdf_id()
    );
    assert!(check.to_string().contains(&expected), "{check}");
}

#[tokio::test]
async fn ordinary_and_cross_dataset_references_do_not_require_local_files() {
    let doc = json!({"_id":"a", "_type":"post",
        "existing":{"asset":{"_type":"reference","_ref":img_id().to_string()}},
        "other":{"_type":"crossDatasetReference","_ref":pdf_id().to_string(),"_dataset":"other"}
    });
    let reader = ArchiveReader::from_reader(Cursor::new(doc.to_string()), default_limits());
    let check = check_archive(reader, &[]).await.unwrap();
    assert!(!check.has_blockers(), "{check}");
    assert_eq!(check.cross_dataset_references, 1);
}

#[tokio::test]
async fn content_mismatches_are_distinct_from_absent_files_and_remote_pointers() {
    let valid = format!("files/{}.pdf", sha1_of(b"file"));
    let stale = format!("images/{}", img_id().file_name());
    let missing = format!("files/{}", mp4_id().file_name());
    let docs = json!({
        "_id":"mixed", "_type":"post",
        "remote":{"_sanityAsset":"image@https://example.invalid/a?private=1"},
        "hero":{"_sanityAsset":format!("image@file://./{stale}")},
        "pdf":{"_sanityAsset":format!("file@file://./{valid}")},
        "movie":{"_sanityAsset":format!("file@file://./{missing}")}
    })
    .to_string();
    let tar = build_tar(&[
        ("data.ndjson", EntryType::Regular, docs.as_bytes()),
        (&valid, EntryType::Regular, b"file"),
        (&stale, EntryType::Regular, b"wrong"),
    ]);
    let reader = ArchiveReader::from_reader(Cursor::new(gzip_bytes(&tar)), default_limits());
    let check = check_archive(reader, &[]).await.unwrap();
    assert_eq!(check.remote_documents.total, 1);
    assert_eq!(check.remote_documents.first[0].id, "mixed");
    assert!(!check.to_string().contains("private=1"));
    assert_eq!(check.missing_assets.first, [mp4_id()]);
    assert_eq!(check.mismatched_assets.first, [img_id()]);
    assert!(
        check.to_string().contains(&format!(
            "missing local asset files: 1, first: {}",
            mp4_id()
        )),
        "{check}"
    );
}

#[tokio::test]
async fn missing_asset_index_stops_at_the_reader_budget() {
    let mut limits = default_limits();
    limits.pipeline_bytes = 1;
    let doc = json!({"_id":"a", "_type":"post", "hero":{
       "_sanityAsset":format!("image@file://./images/{}",img_id().file_name())
    }});
    let reader = ArchiveReader::from_reader(Cursor::new(doc.to_string()), limits);
    let error = check_archive(reader, &[]).await.unwrap_err();
    assert!(matches!(
        error,
        Error::Inventory(liberty_import::InventoryError::Assets { limit: 0, line: 1 })
    ));
    assert!(
        error.to_string().contains("0 distinct local asset"),
        "{error}"
    );
}

#[tokio::test]
async fn missing_release_definitions_require_a_target_check() {
    let source = concat!(
        "{\"_id\":\"versions.later.a\",\"_type\":\"post\"}\n",
        "{\"_id\":\"versions.later.b\",\"_type\":\"post\"}\n",
        "{\"_id\":\"versions.opaque.c\",\"_type\":\"post\",\"_system\":{\"variants\":[{\"_ref\":\"_.variants.nb\"}]}}\n",
        "{\"_id\":\"versions.legacy.d\",\"_type\":\"post\",\"_system\":{\"variant\":{\"_ref\":\"_.variants.nb\"}}}\n"
    );
    let reader = ArchiveReader::from_reader(Cursor::new(source), default_limits());
    let check = check_archive(reader, &[]).await.unwrap();
    assert!(!check.has_blockers(), "{check}");
    let printed = check.to_string();
    assert!(
        printed.contains("release IDs without archive definitions: 1, first: later"),
        "{printed}"
    );
    assert!(
        printed.contains("unverified variant versions: 2"),
        "{printed}"
    );
}

#[tokio::test]
async fn offline_release_planning_is_order_independent_and_redacts_rejected_inputs() {
    let docs = [
        json!({"_id":"versions.beta.one","_type":"post"}),
        json!({"_id":"_.releases.alpha","_type":"system.release","state":"active","name":"alpha"}),
        json!({
            "_id":"_.releases.beta","_type":"system.release","name":"beta",
            "state":"scheduled","publishAt":"2099-01-01T00:00:00Z"
        }),
        json!({"_id":"versions.alpha.two","_type":"post"}),
        json!({"_id":"_.releases.badtime","state":"scheduled","publishAt":"private-value"}),
        json!({"_id":"_.releases.transient","state":"publishing"}),
        json!({"_id":"_.releases.unknown","state":"private-value"}),
        json!({"_id":"_.releases.mismatch","name":"different","state":"active"}),
        json!({"_id":"versions.badtime.three","_type":"post"}),
    ]
    .map(|doc| doc.to_string())
    .join("\n");
    let reader = ArchiveReader::from_reader(Cursor::new(docs), default_limits());
    let check = check_archive(reader, &[]).await.unwrap();
    assert!(check.has_blockers());
    let printed = check.to_string();
    assert!(!printed.contains("private-value"), "{printed}");
    assert!(
        !printed.contains("without archive definitions"),
        "{printed}"
    );
    assert_eq!(check.unverified_releases.total, 4);
    let rejected: Vec<_> = check
        .unverified_releases
        .first
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(
        rejected,
        [
            "_.releases.badtime",
            "_.releases.transient",
            "_.releases.unknown",
            "_.releases.mismatch"
        ]
    );
    assert!(
        printed.contains("unverified release definitions: 4"),
        "{printed}"
    );
}

#[tokio::test]
async fn release_inventory_counts_distinct_scopes_and_honors_the_reader_limit() {
    let mut limits = default_limits();
    limits.max_system_documents = 1;
    let docs = [
        json!({"_id":"versions.alpha.a","_type":"post"}),
        json!({"_id":"versions.alpha.b","_type":"post"}),
        json!({"_id":"_.releases.alpha","state":"active"}),
        json!({"_id":"_.releases.beta","state":"active"}),
    ]
    .map(|doc| doc.to_string())
    .join("\n");
    let reader = ArchiveReader::from_reader(Cursor::new(docs), limits);
    let error = check_archive(reader, &[]).await.unwrap_err();
    assert!(matches!(
        error,
        Error::Inventory(liberty_import::InventoryError::Definitions { line: 4, limit: 1 })
    ));
    assert!(error.to_string().contains("document line 4"), "{error}");
}

/// The upload path can accept changed digests in rehash mode. A partial
/// read must therefore fail in the shared stream, before any hash policy.
#[tokio::test]
async fn resized_files_never_arrive_as_complete_asset_bodies() {
    use liberty_import::ArchiveEntry;
    use std::fs;
    use std::io::ErrorKind;

    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("data.ndjson"), b"").unwrap();
    let files = dir.path().join("files");
    fs::create_dir(&files).unwrap();
    let name = pdf_id().file_name();
    let file = fs::File::create(files.join(&name)).unwrap();
    // A sparse file larger than the reader's bounded chunk queue. Waiting
    // for the first chunk ensures metadata was captured before the resize.
    let declared = default_limits().pipeline_bytes;
    for (size, kind) in [
        (0, ErrorKind::UnexpectedEof),
        (declared + 1, ErrorKind::InvalidData),
    ] {
        file.set_len(declared).unwrap();
        let mut reader = ArchiveReader::open(dir.path(), default_limits()).unwrap();
        let Some(Ok(ArchiveEntry::Asset { mut body, .. })) = reader.next().await else {
            panic!("expected a streamed asset");
        };
        let mut read = body.next_chunk().await.unwrap().unwrap().len() as u64;
        file.set_len(size).unwrap();
        let failure = loop {
            match body.next_chunk().await {
                Some(Ok(chunk)) => read += chunk.len() as u64,
                Some(Err(error)) => break error,
                None => panic!("delivered {read} bytes as a complete {declared}-byte asset"),
            }
        };
        assert!(read <= declared, "delivered bytes past the reservation");
        assert!(failure.to_string().contains(&name), "{failure}");
        assert!(matches!(failure, Error::Io {source, ..} if source.kind() == kind));
        assert!(reader.next().await.is_none());
    }
}

fn padded_export() -> Vec<u8> {
    let doc = br#"{"_id":"a","_type":"post"}"#;
    let mut tar = build_tar(&[("data.ndjson", EntryType::Regular, doc)]);
    tar.resize(16 * 1024, 0);
    tar
}

async fn refuses_tail(bytes: Vec<u8>) {
    let reader = ArchiveReader::from_reader(Cursor::new(bytes.clone()), default_limits());
    let error = check_archive(reader, &[]).await.unwrap_err();
    assert!(matches!(error, Error::MalformedTar { .. }), "{error}");
    assert!(!error.to_string().contains("private"));
    let reader = ArchiveReader::from_reader(Cursor::new(bytes), default_limits());
    assert!(matches!(drain(reader), Err(Error::MalformedTar { .. })));
}

#[tokio::test]
async fn refuses_data_after_tar_padding() {
    let mut tar = padded_export();
    tar.push(1);
    refuses_tail(tar).await;
}

#[tokio::test]
async fn refuses_concatenated_exports_in_plain_and_single_member_gzip() {
    let mut tar = padded_export();
    tar.extend(build_tar(&[(
        "data.ndjson",
        EntryType::Regular,
        br#"{"_id":"private","_type":"post"}"#,
    )]));
    refuses_tail(gzip_bytes(&tar)).await;
    refuses_tail(tar).await;
}

#[tokio::test]
async fn refuses_separate_exports_in_concatenated_gzip_members() {
    let gzip = gzip_bytes(&padded_export());
    refuses_tail([gzip.as_slice(), gzip.as_slice()].concat()).await;
}

#[tokio::test]
async fn accepts_one_padded_tar_even_across_gzip_members() {
    let tar = padded_export();
    let (a, b) = tar.split_at(517);
    let joined = [gzip_bytes(a), gzip_bytes(b)].concat();
    for bytes in [joined, gzip_bytes(&tar), tar] {
        let reader = ArchiveReader::from_reader(Cursor::new(bytes), default_limits());
        let report = check_archive(reader, &[]).await.unwrap();
        assert_eq!(report.documents, 1);
        assert!(!report.has_blockers());
    }
}
