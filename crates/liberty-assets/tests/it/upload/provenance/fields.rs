//! Exported field preservation, server-owned field protection, and idempotent
//! re-imports for provenance uploads.

use liberty_assets::{AssetProvenance, ExportedAssetFields, SERVER_OWNED_ASSET_FIELDS};
use liberty_core::AssetId;
use liberty_value::Value;
use liberty_wire::UploadParams;

use super::{file_with_provenance, image_with_provenance, parse_object};
use crate::upload::harness::{CDN, Harness, dataset, digests, document, staged, text};
use crate::upload::png::noisy;

#[tokio::test]
async fn exported_fields_are_kept() {
    let h = Harness::new().await;
    let ds = dataset("p1", "production");
    let bytes = noisy(20, 10);
    let d = digests(&bytes);
    let expected: AssetId = format!("image-{}-20x10-png", d.sha1).parse().unwrap();

    let exported_json = r##"{
        "_id": "image-0000000000000000000000000000000000000000-1x1-jpg",
        "_type": "evil.asset",
        "_rev": "spoofed-rev",
        "_system": {"delete": true},
        "assetId": "0000000000000000000000000000000000000000",
        "sha1hash": "0000000000000000000000000000000000000000",
        "extension": "exe",
        "mimeType": "text/html",
        "size": 999999999,
        "path": "images/evil/ds/spoofed.exe",
        "url": "https://evil.example/spoofed.exe",
        "uploadId": "spoofed-upload-id",
        "_createdAt": "2023-04-05T06:07:08Z",
        "_updatedAt": "2024-05-06T07:08:09Z",
        "originalFilename": "hero-banner.png",
        "label": "Hero",
        "title": "Hero Banner",
        "description": "Homepage hero image",
        "creditLine": "Photo by Alice",
        "altText": "Mountain sunrise",
        "source": {"id": "src-42", "name": "unsplash", "url": "https://unsplash.com/42"},
        "metadata": {
            "_type": "sanity.imageMetadata",
            "dimensions": {"_type": "sanity.imageDimensions", "width": 20, "height": 10, "aspectRatio": 2},
            "hasAlpha": false,
            "isOpaque": true,
            "lqip": "data:image/png;base64,AAA",
            "blurHash": "L5H2EC=PM+yV0g-mq.wG9c010J}I",
            "palette": {"_type": "sanity.imagePalette", "dominant": {"_type": "sanity.imagePaletteSwatch", "background": "#112233"}},
            "exif": {"_type": "sanity.imageExifMetadata", "ISO": 100},
            "location": {"_type": "geopoint", "lat": 52.37, "lng": 4.89}
        },
        "customTag": "editorial"
    }"##;
    let fields = ExportedAssetFields::from_object(&parse_object(exported_json));
    for key in SERVER_OWNED_ASSET_FIELDS {
        assert!(
            fields.as_object().get(key).is_none(),
            "server-owned key `{key}` must be stripped at construction"
        );
    }

    let outcome = h
        .upload(
            &ds,
            image_with_provenance(AssetProvenance::exact(expected.clone(), fields)),
            bytes,
        )
        .await
        .unwrap();
    let (doc, is_new) = document(&outcome);
    assert!(is_new);

    assert_eq!(text(doc, "_id"), expected.to_string());
    assert_eq!(text(doc, "_type"), "sanity.imageAsset");
    assert_eq!(text(doc, "assetId"), d.sha1.to_string());
    assert_eq!(text(doc, "sha1hash"), d.sha1.to_string());
    assert_eq!(text(doc, "extension"), "png");
    assert_eq!(text(doc, "mimeType"), "image/png");
    assert_eq!(
        doc.get("size").and_then(Value::as_f64),
        Some(f64::from(u32::try_from(d.size).unwrap()))
    );
    let expected_path = format!("images/p1/production/{}-20x10.png", d.sha1);
    assert_eq!(text(doc, "path"), expected_path);
    assert_eq!(text(doc, "url"), format!("{CDN}/{expected_path}"));
    assert!(doc.get("uploadId").is_none());
    assert!(doc.get("_system").is_none(), "_system cannot be spoofed");
    assert!(
        doc.get("_rev").is_none(),
        "fake store never sets spoofed _rev"
    );

    assert_eq!(text(doc, "_createdAt"), "2023-04-05T06:07:08Z");
    assert_eq!(text(doc, "_updatedAt"), "2024-05-06T07:08:09Z");
    assert_eq!(text(doc, "originalFilename"), "hero-banner.png");
    assert_eq!(text(doc, "label"), "Hero");
    assert_eq!(text(doc, "title"), "Hero Banner");
    assert_eq!(text(doc, "description"), "Homepage hero image");
    assert_eq!(text(doc, "creditLine"), "Photo by Alice");
    assert_eq!(text(doc, "altText"), "Mountain sunrise");
    assert_eq!(text(doc, "customTag"), "editorial");
    assert_eq!(text(doc.get("source").unwrap(), "id"), "src-42");

    let metadata = doc.get("metadata").unwrap();
    assert_eq!(text(metadata, "lqip"), "data:image/png;base64,AAA");
    assert_eq!(text(metadata, "blurHash"), "L5H2EC=PM+yV0g-mq.wG9c010J}I");
    assert!(metadata.get("palette").is_some());
    assert!(metadata.get("exif").is_some());
    assert!(metadata.get("location").is_some());

    // Without exported metadata, header facts still populate metadata (zero decodes).
    let bare_bytes = noisy(12, 8);
    let bare_expected: AssetId = format!("image-{}-12x8-png", digests(&bare_bytes).sha1)
        .parse()
        .unwrap();
    let bare_out = h
        .upload(
            &ds,
            image_with_provenance(AssetProvenance::exact(
                bare_expected,
                ExportedAssetFields::empty(),
            )),
            bare_bytes,
        )
        .await
        .unwrap();
    let bare_meta = document(&bare_out).0.get("metadata").unwrap();
    assert_eq!(
        bare_meta
            .get("dimensions")
            .and_then(|d| d.get("width"))
            .and_then(Value::as_f64),
        Some(12.0)
    );
    assert!(bare_meta.get("lqip").is_none());
}

#[tokio::test]
async fn second_import_is_existing_not_new() {
    let h = Harness::new().await;
    let ds = dataset("p1", "production");

    let img_bytes = noisy(16, 10);
    let img_id: AssetId = format!("image-{}-16x10-png", digests(&img_bytes).sha1)
        .parse()
        .unwrap();
    let first_fields = ExportedAssetFields::from_object(&parse_object(r#"{"label":"original"}"#));
    let first = h
        .upload(
            &ds,
            image_with_provenance(AssetProvenance::exact(img_id.clone(), first_fields)),
            img_bytes.clone(),
        )
        .await
        .unwrap();
    let second_fields = ExportedAssetFields::from_object(&parse_object(r#"{"label":"ignored"}"#));
    let second = h
        .upload(
            &ds,
            image_with_provenance(AssetProvenance::exact(img_id, second_fields)),
            img_bytes,
        )
        .await
        .unwrap();
    let ((first_doc, first_new), (second_doc, second_new)) = (document(&first), document(&second));
    assert!(first_new);
    assert!(!second_new, "second import must return Existing");
    assert_eq!(text(first_doc, "_id"), text(second_doc, "_id"));
    assert_eq!(text(second_doc, "label"), "original");
    assert_eq!(h.pool.total_admitted(), 0);

    let file_bytes = b"idempotent imported file".to_vec();
    let file_id: AssetId = format!("file-{}-txt", digests(&file_bytes).sha1)
        .parse()
        .unwrap();
    let f1 = h
        .upload(
            &ds,
            file_with_provenance(
                Some("text/plain"),
                UploadParams::default(),
                AssetProvenance::exact(
                    file_id.clone(),
                    ExportedAssetFields::from_object(&parse_object(
                        r#"{"originalFilename":"note.txt","title":"First"}"#,
                    )),
                ),
            ),
            file_bytes.clone(),
        )
        .await
        .unwrap();
    let f2 = h
        .upload(
            &ds,
            file_with_provenance(
                Some("text/plain"),
                UploadParams::default(),
                AssetProvenance::exact(
                    file_id,
                    ExportedAssetFields::from_object(&parse_object(
                        r#"{"originalFilename":"note.txt","title":"Second"}"#,
                    )),
                ),
            ),
            file_bytes,
        )
        .await
        .unwrap();
    assert!(document(&f1).1);
    assert!(!document(&f2).1, "second file import must return Existing");
    assert_eq!(text(document(&f2).0, "title"), "First");
    assert_eq!(staged(&h.blobs).await, 0);
}

#[tokio::test]
async fn malformed_exported_fields_fall_back_safely() {
    let h = Harness::new().await;
    let ds = dataset("p1", "production");

    for (idx, bad_meta) in [r#""bad""#, "123", "[]", "null"].into_iter().enumerate() {
        let width = 10 + u32::try_from(idx).unwrap();
        let bytes = noisy(width, 8);
        let id: AssetId = format!("image-{}-{width}x8-png", digests(&bytes).sha1)
            .parse()
            .unwrap();
        let json = format!(
            r#"{{
                "metadata": {bad_meta},
                "originalFilename": 123,
                "label": null,
                "source": "not-an-object"
            }}"#
        );
        let fields = ExportedAssetFields::from_object(&parse_object(&json));
        assert!(
            fields.metadata().is_none(),
            "non-object metadata {bad_meta} must be rejected"
        );
        let req = liberty_assets::UploadRequest {
            kind: liberty_assets::UploadKind::Image,
            declared_type: None,
            params: UploadParams {
                filename: Some("fallback.png".into()),
                label: Some("fallback-label".into()),
                ..UploadParams::default()
            },
            provenance: Some(AssetProvenance::exact(id, fields)),
        };
        let outcome = h.upload(&ds, req, bytes).await.unwrap();
        let (doc, is_new) = document(&outcome);
        assert!(is_new);
        let meta = doc.get("metadata").unwrap();
        assert!(
            meta.as_object().is_some(),
            "header metadata fallback for {bad_meta}"
        );
        assert_eq!(
            meta.get("dimensions")
                .and_then(|d| d.get("width"))
                .and_then(Value::as_f64),
            Some(f64::from(width))
        );
        assert_eq!(text(doc, "originalFilename"), "fallback.png");
        assert_eq!(text(doc, "label"), "fallback-label");
        assert!(doc.get("source").is_none());
    }
}
