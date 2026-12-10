//! Id matching, mismatch refusal (Q5), and exported file extension/MIME
//! resolution for provenance uploads.

use liberty_assets::{AssetError, AssetProvenance, BlobKey, ExportedAssetFields};
use liberty_core::AssetId;
use liberty_value::Value;
use liberty_wire::UploadParams;

use super::{file_with_provenance, image_with_provenance, parse_object};
use crate::upload::harness::{Harness, dataset, digests, document, file, image, staged, text};
use crate::upload::png::{noisy, png};

#[tokio::test]
async fn provenance_id_matches_bytes() {
    let bytes = png(16, 12, |x, y| {
        [
            u8::try_from(x * 7).unwrap(),
            u8::try_from(y * 9).unwrap(),
            120,
            255,
        ]
    });
    let sha1 = digests(&bytes).sha1;
    let expected: AssetId = format!("image-{sha1}-16x12-png").parse().unwrap();

    let http_harness = Harness::new().await;
    let ds = dataset("p1", "production");
    let http_out = http_harness
        .upload(&ds, image(UploadParams::default()), bytes.clone())
        .await
        .unwrap();
    let (http_doc, _) = document(&http_out);

    let import_harness = Harness::new().await;
    let prov = AssetProvenance::exact(expected, ExportedAssetFields::empty());
    let import_out = import_harness
        .upload(&ds, image_with_provenance(prov), bytes)
        .await
        .unwrap();
    let (import_doc, is_new) = document(&import_out);
    assert!(is_new);
    for key in [
        "_id",
        "_type",
        "assetId",
        "sha1hash",
        "extension",
        "mimeType",
        "path",
        "url",
    ] {
        assert_eq!(text(import_doc, key), text(http_doc, key), "image {key}");
    }
    assert_eq!(
        import_doc.get("size").and_then(Value::as_f64),
        http_doc.get("size").and_then(Value::as_f64)
    );

    let file_bytes = b"%PDF-1.7 provenance file match".to_vec();
    let file_sha1 = digests(&file_bytes).sha1;
    let file_expected: AssetId = format!("file-{file_sha1}-pdf").parse().unwrap();
    let file_params = UploadParams {
        filename: Some("Report.PDF".into()),
        ..UploadParams::default()
    };
    let http_file = http_harness
        .upload(
            &ds,
            file("application/pdf", file_params),
            file_bytes.clone(),
        )
        .await
        .unwrap();
    let file_fields =
        ExportedAssetFields::from_object(&parse_object(r#"{"originalFilename":"Report.PDF"}"#));
    let import_file = import_harness
        .upload(
            &ds,
            file_with_provenance(
                Some("application/pdf"),
                UploadParams::default(),
                AssetProvenance::exact(file_expected, file_fields),
            ),
            file_bytes,
        )
        .await
        .unwrap();
    let (http_fdoc, _) = document(&http_file);
    let (import_fdoc, f_new) = document(&import_file);
    assert!(f_new);
    for key in [
        "_id",
        "_type",
        "assetId",
        "sha1hash",
        "extension",
        "mimeType",
        "originalFilename",
        "path",
        "url",
    ] {
        assert_eq!(text(import_fdoc, key), text(http_fdoc, key), "file {key}");
    }
}

#[tokio::test]
async fn mismatched_bytes_are_refused() {
    let h = Harness::new().await;
    let ds = dataset("p1", "production");
    let bytes = noisy(24, 16);
    let d = digests(&bytes);
    let computed_id: AssetId = format!("image-{}-24x16-png", d.sha1).parse().unwrap();

    let wrong_sha1: AssetId = format!("image-{}-24x16-png", "a".repeat(40))
        .parse()
        .unwrap();
    let wrong_dims: AssetId = format!("image-{}-16x24-png", d.sha1).parse().unwrap();
    let wrong_ext: AssetId = format!("image-{}-24x16-jpg", d.sha1).parse().unwrap();
    let wrong_kind: AssetId = format!("file-{}-png", d.sha1).parse().unwrap();

    for expected in [wrong_sha1, wrong_dims, wrong_ext, wrong_kind] {
        let prov = AssetProvenance::exact(expected.clone(), ExportedAssetFields::empty());
        let err = h
            .upload(&ds, image_with_provenance(prov), bytes.clone())
            .await
            .unwrap_err();
        match err {
            AssetError::IdMismatch {
                expected: got_expected,
                computed: got_computed,
            } => {
                assert_eq!(got_expected, expected);
                assert_eq!(got_computed, computed_id);
            }
            other => panic!("expected IdMismatch for {expected}, got {other:?}"),
        }
    }

    assert!(h.catalog.state().rows.is_empty(), "no blob claimed");
    assert!(
        h.catalog.state().asset_documents.is_empty(),
        "no document written"
    );
    assert!(
        !h.blobs.exists(&BlobKey::blob(&d.sha256)).await,
        "no blob stored"
    );
    assert_eq!(h.pool.total_admitted(), 0, "no decode ran on mismatch");

    let file_bytes = b"file bytes for mismatch check".to_vec();
    let fd = digests(&file_bytes);
    let bad_file_sha1: AssetId = format!("file-{}-pdf", "b".repeat(40)).parse().unwrap();
    let bad_file_kind: AssetId = format!("image-{}-10x10-png", fd.sha1).parse().unwrap();

    for expected in [bad_file_sha1, bad_file_kind] {
        let prov = AssetProvenance::exact(expected.clone(), ExportedAssetFields::empty());
        let err = h
            .upload(
                &ds,
                file_with_provenance(None, UploadParams::default(), prov),
                file_bytes.clone(),
            )
            .await
            .unwrap_err();
        match err {
            AssetError::IdMismatch {
                expected: got_expected,
                computed: got_computed,
            } => {
                assert_eq!(got_expected, expected);
                assert_eq!(got_computed.sha1, fd.sha1);
                assert_ne!(got_computed, expected);
            }
            other => panic!("expected file IdMismatch for {expected}, got {other:?}"),
        }
    }

    assert!(h.catalog.state().rows.is_empty(), "no file blob claimed");
    assert!(
        h.catalog.state().asset_documents.is_empty(),
        "no file document written"
    );
    assert!(
        !h.blobs.exists(&BlobKey::blob(&fd.sha256)).await,
        "no file blob promoted"
    );
    assert_eq!(staged(&h.blobs).await, 0, "staging object cleaned up");
}

#[tokio::test]
async fn exported_file_extension_and_mime_follow_expected_id() {
    let h = Harness::new().await;
    let ds = dataset("p1", "production");

    let cases: &[(&[u8], &str, &str, Option<&str>)] = &[
        (
            b"%PDF-1.7 bare file without assets.json entry",
            "pdf",
            "application/pdf",
            None,
        ),
        (
            b"%PDF-1.7 file whose originalFilename has no dot",
            "pdf",
            "application/pdf",
            Some("Q4 Report"),
        ),
        (
            b"%PDF-1.7 file whose originalFilename has version dot",
            "pdf",
            "application/pdf",
            Some("v1.2"),
        ),
        (
            b"%PDF-1.7 file whose originalFilename was renamed",
            "pdf",
            "application/pdf",
            Some("renamed.bak"),
        ),
        (b"ftypisom exported mp4 bytes", "mp4", "video/mp4", None),
        (
            b"unknown extension binary payload",
            "bin",
            "application/octet-stream",
            None,
        ),
    ];

    for (raw, ext, want_mime, orig_name) in cases {
        let d = digests(raw);
        let expected: AssetId = format!("file-{}-{ext}", d.sha1).parse().unwrap();
        let fields = match orig_name {
            Some(name) => ExportedAssetFields::from_object(&parse_object(&format!(
                r#"{{"originalFilename":"{name}"}}"#
            ))),
            None => ExportedAssetFields::empty(),
        };
        let outcome = h
            .upload(
                &ds,
                file_with_provenance(
                    None,
                    UploadParams::default(),
                    AssetProvenance::exact(expected.clone(), fields),
                ),
                raw.to_vec(),
            )
            .await
            .unwrap_or_else(|err| panic!("case {ext}/{orig_name:?} failed: {err:?}"));
        let (doc, is_new) = document(&outcome);
        assert!(is_new);
        assert_eq!(text(doc, "_id"), expected.to_string());
        assert_eq!(text(doc, "extension"), *ext);
        assert_eq!(text(doc, "mimeType"), *want_mime);
        if let Some(name) = orig_name {
            assert_eq!(text(doc, "originalFilename"), *name);
        }
    }
}
