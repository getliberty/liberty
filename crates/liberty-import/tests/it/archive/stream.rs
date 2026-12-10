//! Functional streaming tests: tarballs, directories, bare NDJSON, chunked
//! asset bodies, and streaming `assets.json` provenance fields.

use std::fs;
use std::io::Cursor;

use liberty_assets::SERVER_OWNED_ASSET_FIELDS;
use liberty_core::{AssetFamily, AssetId, Sha1Hex};
use liberty_import::{ArchiveEntry, ArchiveReader, Error};
use liberty_store::AssetFieldKey;
use tar::EntryType;
use tempfile::TempDir;

use super::fixtures::{
    Collected, FILE_SHA1, IMG_SHA1, MP4_SHA1, build_tar, default_limits, drain, gzip_bytes, img_id,
    mp4_id, pdf_id,
};

#[test]
fn reads_tarball_directory_and_bare_ndjson() {
    let doc1 = r#"{"_id":"doc-1","_type":"post","title":"One"}"#;
    let doc2 = r#"{"_id":"doc-2","_type":"post","title":"Two"}"#;
    let ndjson = format!("{doc1}\n{doc2}\n");
    let assets_json = format!(
        r#"{{"image-{IMG_SHA1}":{{"originalFilename":"cat.jpg","label":"hero"}},"file-{FILE_SHA1}":{{"originalFilename":"doc.pdf"}}}}"#
    );
    let img_bytes = b"fake-jpeg-bytes".as_slice();
    let pdf_bytes = b"%PDF-1.7".as_slice();
    let mp4_bytes = b"fake-mp4".as_slice();

    let tar_bytes = build_tar(&[
        (
            "my-export/data.ndjson",
            EntryType::Regular,
            ndjson.as_bytes(),
        ),
        (
            "my-export/assets.json",
            EntryType::Regular,
            assets_json.as_bytes(),
        ),
        (
            &format!("my-export/files/{FILE_SHA1}.pdf"),
            EntryType::Regular,
            pdf_bytes,
        ),
        (
            &format!("my-export/files/{MP4_SHA1}-mp4.bin"),
            EntryType::Regular,
            mp4_bytes,
        ),
        (
            &format!("my-export/images/{IMG_SHA1}-800x600.jpg"),
            EntryType::Regular,
            img_bytes,
        ),
    ]);
    let tgz_bytes = gzip_bytes(&tar_bytes);

    let from_tar = drain(ArchiveReader::from_reader(
        Cursor::new(tar_bytes),
        default_limits(),
    ))
    .unwrap();
    let from_tgz = drain(ArchiveReader::from_reader(
        Cursor::new(tgz_bytes),
        default_limits(),
    ))
    .unwrap();
    assert_eq!(from_tar, from_tgz);

    let dir = TempDir::new().unwrap();
    let root = dir.path().join("my-export");
    fs::create_dir_all(root.join("files")).unwrap();
    fs::create_dir_all(root.join("images")).unwrap();
    fs::write(root.join("data.ndjson"), &ndjson).unwrap();
    fs::write(root.join("assets.json"), &assets_json).unwrap();
    fs::write(
        root.join("files").join(format!("{FILE_SHA1}.pdf")),
        pdf_bytes,
    )
    .unwrap();
    fs::write(
        root.join("files").join(format!("{MP4_SHA1}-mp4.bin")),
        mp4_bytes,
    )
    .unwrap();
    fs::write(
        root.join("images").join(format!("{IMG_SHA1}-800x600.jpg")),
        img_bytes,
    )
    .unwrap();

    let from_dir = drain(ArchiveReader::open(dir.path(), default_limits()).unwrap()).unwrap();
    assert_eq!(from_dir, from_tar);

    let asset_ids: Vec<AssetId> = from_tar
        .iter()
        .filter_map(|item| match item {
            Collected::Asset(id, _) => Some(id.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(asset_ids, vec![pdf_id(), mp4_id(), img_id()]);

    let ndjson_path = dir.path().join("bare.ndjson");
    fs::write(&ndjson_path, &ndjson).unwrap();
    let from_bare_file =
        drain(ArchiveReader::open(&ndjson_path, default_limits()).unwrap()).unwrap();
    let from_bare_reader = drain(ArchiveReader::from_reader(
        Cursor::new(ndjson.into_bytes()),
        default_limits(),
    ))
    .unwrap();
    let expected_docs = vec![
        Collected::Doc(1, doc1.to_owned()),
        Collected::Doc(2, doc2.to_owned()),
    ];
    assert_eq!(from_bare_file, expected_docs);
    assert_eq!(from_bare_reader, expected_docs);
}

#[test]
fn entries_stream_in_order_without_extraction() {
    let ndjson = "{\"_id\":\"a\",\"_type\":\"p\"}\n{\"_id\":\"b\",\"_type\":\"p\"}\n";
    let assets_json = format!(r#"{{"image-{IMG_SHA1}":{{"title":"Hero"}}}}"#);
    let big_image = vec![0x42u8; 200 * 1024];
    let tar_bytes = build_tar(&[
        ("export/data.ndjson", EntryType::Regular, ndjson.as_bytes()),
        (
            "export/assets.json",
            EntryType::Regular,
            assets_json.as_bytes(),
        ),
        (
            &format!("export/images/{IMG_SHA1}-800x600.jpg"),
            EntryType::Regular,
            &big_image,
        ),
    ]);

    let mut reader =
        ArchiveReader::from_reader(Cursor::new(gzip_bytes(&tar_bytes)), default_limits());
    assert!(matches!(
        reader.next_blocking().unwrap().unwrap(),
        ArchiveEntry::Document { line: 1, .. }
    ));
    assert!(matches!(
        reader.next_blocking().unwrap().unwrap(),
        ArchiveEntry::Document { line: 2, .. }
    ));
    assert!(matches!(
        reader.next_blocking().unwrap().unwrap(),
        ArchiveEntry::AssetFields { .. }
    ));

    let ArchiveEntry::Asset {
        id,
        declared_size,
        mut body,
        ..
    } = reader.next_blocking().unwrap().unwrap()
    else {
        panic!("expected Asset entry");
    };
    assert_eq!(id, img_id());
    assert_eq!(declared_size, big_image.len() as u64);

    let mut chunks = 0usize;
    let mut assembled = Vec::new();
    while let Some(chunk) = body.next_chunk_blocking() {
        let bytes = chunk.unwrap();
        assert!(!bytes.is_empty());
        chunks += 1;
        assembled.extend_from_slice(&bytes);
    }
    assert!(chunks >= 3, "expected bounded chunks, got {chunks}");
    assert_eq!(assembled, big_image);
    assert!(reader.next_blocking().is_none());
}

#[test]
fn assets_json_entry_maps_to_provenance() {
    let assets_json = format!(
        r#"{{
            "image-{IMG_SHA1}": {{
                "_id": "image-{IMG_SHA1}-800x600-jpg",
                "_type": "sanity.imageAsset",
                "_rev": "rev-old",
                "_createdAt": "2025-01-01T00:00:00Z",
                "_updatedAt": "2025-01-02T00:00:00Z",
                "sha1hash": "{IMG_SHA1}",
                "size": 1234,
                "uploadId": "up-1",
                "originalFilename": "hero.jpg",
                "label": "Hero",
                "title": "Main Banner",
                "altText": "A cat",
                "metadata": {{"lqip": "data:image/jpeg;base64,abc", "dimensions": {{"width": 800, "height": 600}}}}
            }},
            "file-{FILE_SHA1}": {{
                "originalFilename": "manual.pdf",
                "description": "User guide"
            }}
        }}"#
    );
    let tar_bytes = build_tar(&[
        ("export/data.ndjson", EntryType::Regular, b""),
        (
            "export/assets.json",
            EntryType::Regular,
            assets_json.as_bytes(),
        ),
    ]);
    let entries = drain(ArchiveReader::from_reader(
        Cursor::new(tar_bytes),
        default_limits(),
    ))
    .unwrap();
    assert_eq!(entries.len(), 2);

    let Collected::AssetFields(img_key, img_fields) = &entries[0] else {
        panic!("expected image AssetFields");
    };
    assert_eq!(
        *img_key,
        AssetFieldKey {
            family: AssetFamily::Image,
            sha1: IMG_SHA1.parse::<Sha1Hex>().unwrap(),
        }
    );
    assert_eq!(img_fields.original_filename(), Some("hero.jpg"));
    assert_eq!(img_fields.created_at(), Some("2025-01-01T00:00:00Z"));
    assert_eq!(img_fields.updated_at(), Some("2025-01-02T00:00:00Z"));
    assert!(img_fields.metadata().is_some());

    // One implementation: `liberty-assets`' `ExportedAssetFields` strips the
    // server-owned fields and keeps the exported timestamps (Q4).
    let restorable = img_fields.as_object();
    for stripped in SERVER_OWNED_ASSET_FIELDS {
        assert!(
            restorable.get(stripped).is_none(),
            "{stripped} must be stripped"
        );
    }
    assert_eq!(
        restorable.get("altText").and_then(|v| v.as_str()),
        Some("A cat")
    );
    assert_eq!(
        restorable.get("_createdAt").and_then(|v| v.as_str()),
        Some("2025-01-01T00:00:00Z")
    );
    assert!(restorable.get("uploadId").is_none());
    assert!(restorable.get("_rev").is_none());

    let Collected::AssetFields(file_key, file_fields) = &entries[1] else {
        panic!("expected file AssetFields");
    };
    assert_eq!(file_key.family, AssetFamily::File);
    assert_eq!(file_fields.original_filename(), Some("manual.pdf"));

    let bad_tar = build_tar(&[
        ("export/data.ndjson", EntryType::Regular, b""),
        ("export/assets.json", EntryType::Regular, b"{not json"),
    ]);
    let err = drain(ArchiveReader::from_reader(
        Cursor::new(bad_tar),
        default_limits(),
    ))
    .unwrap_err();
    assert!(
        matches!(err, Error::InvalidAssetsJson { .. }),
        "got {err:?}"
    );
}

#[tokio::test]
async fn import_check_scans_compressed_archives_and_reports_target_requirements() {
    let docs = concat!(
        "{\"_id\":\"_.groups.editors\",\"_type\":\"system.group\"}\n",
        "{\"_id\":\"article\",\"_type\":\"post\",\"ref\":{\"_ref\":\"doc\",\"_dataset\":\"other\"}}\n"
    );
    let sha1 = "971c419dd609331343dee105fffd0f4608dc0bf2"; // b"file"
    let fields = format!(r#"{{"file-{sha1}":{{"originalFilename":"manual.pdf"}}}}"#);
    let file = format!("files/{sha1}.pdf");
    let bytes = build_tar(&[
        ("data.ndjson", EntryType::Regular, docs.as_bytes()),
        ("assets.json", EntryType::Regular, fields.as_bytes()),
        (&file, EntryType::Regular, b"file"),
    ]);
    let reader = ArchiveReader::from_reader(Cursor::new(gzip_bytes(&bytes)), default_limits());
    let check = liberty_import::check_archive(reader, &[]).await.unwrap();
    assert!(!check.has_blockers());
    assert_eq!(check.documents, 2);
    assert_eq!(check.asset_files, 1);
    assert_eq!(check.asset_fields, 1);
    assert_eq!(check.cross_dataset_references, 1);
    assert_eq!(check.system_documents.projected.total, 1);
}
