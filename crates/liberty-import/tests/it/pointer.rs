//! Integration tests for `_sanityAsset` pointer restoration, reference clean-up,
//! literal CDN URL counting (Q7), remote pointer refusal (Q8), and `MAX_DEPTH` bounds.

use liberty_core::{AssetId, ProjectId};
use liberty_import::{Error, REFERENCE_CLEANUP_RULES, TransformOptions, transform_document};
use liberty_value::{MAX_DEPTH, Object, Str, Value};

const IMG_SHA1: &str = "928ac96d53b0c9049836c86ff25fd3c009039a16";
const FILE_SHA1: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const MP4_SHA1: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

#[test]
fn pointer_restores_reference_in_place() {
    let raw = format!(
        r#"{{
            "_id": "post-1",
            "_type": "post",
            "cover": {{
                "_sanityAsset": "image@file://./images/{IMG_SHA1}-800x600.jpg",
                "_type": "image",
                "crop": {{"top": 0.1}},
                "hotspot": {{"x": 0.5}}
            }},
            "attachment": {{
                "_sanityAsset": "file@file://./files/{MP4_SHA1}-mp4.bin",
                "_type": "file",
                "caption": "demo"
            }},
            "bare": {{
                "_sanityAsset": "image@file://./images/{IMG_SHA1}-800x600.jpg"
            }},
            "body": [
                {{
                    "_type": "block",
                    "_key": "b1",
                    "children": [
                        {{"_type": "span", "text": "hello"}}
                    ],
                    "markDefs": [
                        {{"_key": "m1", "_type": "internalLink", "reference": {{"_ref": "author-1"}}}}
                    ]
                }},
                {{
                    "_sanityAsset": "file@file://./files/{FILE_SHA1}.pdf",
                    "_key": "f1",
                    "_type": "file"
                }}
            ],
            "cross": {{"_ref": "other-doc", "_dataset": "other", "_projectId": "oldproj"}},
            "_system": {{"base": {{"id": "x", "_ref": "sys-id"}}}}
        }}"#
    );
    let doc: Value = raw.parse().unwrap();
    let target: ProjectId = "newproj".parse().unwrap();
    let opts = TransformOptions {
        target_project_id: Some(&target),
        skip_cross_dataset_references: false,
        literal_cdn_hosts: &[],
        rehashed_assets: None,
    };

    let (transformed, report) = transform_document(doc, &opts).unwrap();

    // 1. Sibling fields preserved in order; `_sanityAsset` removed; `asset` appended last (CLI order).
    let cover = transformed.get("cover").unwrap().as_object().unwrap();
    let cover_keys: Vec<&str> = cover.keys().map(Str::as_str).collect();
    assert_eq!(cover_keys, ["_type", "crop", "hotspot", "asset"]);
    let expected_img = format!("image-{IMG_SHA1}-800x600-jpg");
    assert_eq!(
        cover
            .get("asset")
            .and_then(|v| v.get("_ref"))
            .and_then(Value::as_str),
        Some(expected_img.as_str())
    );
    assert_eq!(
        cover
            .get("asset")
            .and_then(|v| v.get("_type"))
            .and_then(Value::as_str),
        Some("reference")
    );

    // 2. `.bin` fallback file pointer restores exact AssetId (`file-<sha1>-mp4`).
    let attachment = transformed.get("attachment").unwrap().as_object().unwrap();
    assert_eq!(
        attachment
            .get("asset")
            .and_then(|v| v.get("_ref"))
            .and_then(Value::as_str),
        Some(format!("file-{MP4_SHA1}-mp4").as_str())
    );
    assert_eq!(
        attachment.get("caption").and_then(Value::as_str),
        Some("demo")
    );

    // 3. Sole-key `_sanityAsset` object gets `_type` from family + `asset` reference.
    let bare = transformed.get("bare").unwrap().as_object().unwrap();
    assert_eq!(bare.get("_type").and_then(Value::as_str), Some("image"));
    assert_eq!(
        bare.get("asset")
            .and_then(|v| v.get("_ref"))
            .and_then(Value::as_str),
        Some(expected_img.as_str())
    );

    // 4. Nested inside Portable Text array + reference clean-up adds `_type: "reference"`.
    let body = transformed.get("body").unwrap().as_array().unwrap();
    let mark_ref = body
        .get(0)
        .unwrap()
        .get("markDefs")
        .unwrap()
        .as_array()
        .unwrap()
        .get(0)
        .unwrap()
        .get("reference")
        .unwrap();
    assert_eq!(
        mark_ref.get("_type").and_then(Value::as_str),
        Some("reference")
    );
    let body_file = body.get(1).unwrap().as_object().unwrap();
    assert_eq!(
        body_file
            .get("asset")
            .and_then(|v| v.get("_ref"))
            .and_then(Value::as_str),
        Some(format!("file-{FILE_SHA1}-pdf").as_str())
    );

    // 5. Cross-dataset `_projectId` rewritten to target and `_type` added.
    let cross = transformed.get("cross").unwrap();
    assert_eq!(
        cross.get("_projectId").and_then(Value::as_str),
        Some("newproj")
    );
    assert_eq!(
        cross.get("_type").and_then(Value::as_str),
        Some("reference")
    );

    // 6. Top-level `_system` subtree untouched (no `_type` added).
    let sys_base = transformed.get("_system").unwrap().get("base").unwrap();
    assert!(sys_base.get("_type").is_none());

    // 7. Report lists all 4 restored asset ids.
    assert_eq!(report.restored_assets.len(), 4);
    assert_eq!(
        report.restored_assets[0],
        expected_img.parse::<AssetId>().unwrap()
    );
    assert_eq!(REFERENCE_CLEANUP_RULES.len(), 4);

    // 8. `--skip-cross-dataset-references` deletes `_dataset` references.
    let skip_opts = TransformOptions {
        target_project_id: Some(&target),
        skip_cross_dataset_references: true,
        literal_cdn_hosts: &[],
        rehashed_assets: None,
    };
    let doc_skip: Value = r#"{
        "_id": "post-2",
        "_type": "post",
        "keep": {"_ref": "local-1"},
        "dropMe": {"_ref": "ext-1", "_dataset": "other"},
        "list": [{"_ref": "ext-2", "_dataset": "other"}, {"_ref": "local-2"}],
        "_system": {"base": {"_ref": "sys-ext", "_dataset": "other"}}
    }"#
    .parse()
    .unwrap();
    let (cleaned, skip_report) = transform_document(doc_skip, &skip_opts).unwrap();
    assert!(cleaned.get("dropMe").is_none());
    assert_eq!(
        cleaned
            .get("keep")
            .and_then(|v| v.get("_type"))
            .and_then(Value::as_str),
        Some("reference")
    );
    let list = cleaned.get("list").unwrap().as_array().unwrap();
    assert!(list.get(0).unwrap().is_null());
    assert_eq!(
        list.get(1).unwrap().get("_type").and_then(Value::as_str),
        Some("reference")
    );
    // `_system` still untouched even with `skip_cross_dataset_references`.
    assert!(cleaned.get("_system").unwrap().get("base").is_some());
    assert_eq!(skip_report.dropped_cross_dataset_references, 2);
}

#[test]
fn remote_pointer_is_refused_naming_the_cli() {
    for remote in [
        "image@https://example.com/photo.jpg",
        "file@http://example.com/doc.pdf",
        "image@ftp://example.com/photo.png",
    ] {
        let doc: Value =
            format!(r#"{{"_id":"d1","_type":"post","hero":{{"_sanityAsset":"{remote}"}}}}"#)
                .parse()
                .unwrap();
        let err = transform_document(doc, &TransformOptions::default()).unwrap_err();
        assert!(
            matches!(err, Error::RemoteAssetPointer { .. }),
            "expected RemoteAssetPointer for {remote}, got {err:?}"
        );
        let msg = err.to_string();
        assert!(!msg.contains(remote));
        assert!(
            msg.contains("sanity dataset import"),
            "error must name `sanity dataset import`, got: {msg}"
        );
    }

    // Absolute file:// or traversal paths in `_sanityAsset` are refused too.
    for bad in [
        "image@file:///etc/passwd",
        "image@file://./images/../secret.jpg",
        "image@file://./files/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa.pdf",
        "not-a-valid-pointer",
    ] {
        let doc: Value =
            format!(r#"{{"_id":"d1","_type":"post","hero":{{"_sanityAsset":"{bad}"}}}}"#)
                .parse()
                .unwrap();
        let err = transform_document(doc, &TransformOptions::default()).unwrap_err();
        assert!(
            matches!(err, Error::InvalidAssetPointer { .. }),
            "expected InvalidAssetPointer for {bad}, got {err:?}"
        );
    }
}

#[test]
fn literal_cdn_urls_are_counted_without_rewriting() {
    let raw = format!(
        r#"{{
            "_id": "post-cdn",
            "_type": "post",
            "directUrl": "https://cdn.example.test/images/proj/prod/{IMG_SHA1}-800x600.jpg",
            "markdown": "See https://cdn.example.test/files/proj/prod/{FILE_SHA1}.pdf and //CDN.EXAMPLE.TEST/images/proj/prod/{IMG_SHA1}-800x600.jpg?w=200",
            "notCdn": "https://notcdn.example.test/images/proj/prod/a.jpg",
            "body": [
                {{"_type": "block", "markDefs": [{{"_type": "link", "href": "http://cdn.example.test/files/p/d/a.pdf"}}]}}
            ]
        }}"#
    );
    let doc: Value = raw.parse().unwrap();
    let expected_json = doc.to_json_string();
    let opts = TransformOptions {
        literal_cdn_hosts: &["cdn.example.test"],
        ..TransformOptions::default()
    };

    let (transformed, report) = transform_document(doc, &opts).unwrap();
    assert_eq!(transformed.to_json_string(), expected_json);
    assert!(report.has_literal_cdn_urls());
    assert_eq!(report.literal_cdn_urls, 4);
}

#[test]
fn deep_nesting_respects_max_depth() {
    // Build a Value nested to `MAX_DEPTH + 1` via constructors (which don't enforce depth).
    let mut deep = Value::from("leaf");
    for _ in 0..=MAX_DEPTH {
        let mut obj = Object::new();
        obj.insert("nested", deep);
        deep = Value::Object(obj);
    }
    let err = transform_document(deep, &TransformOptions::default()).unwrap_err();
    assert!(
        matches!(err, Error::MaxDepthExceeded { max_depth, .. } if max_depth == MAX_DEPTH),
        "expected MaxDepthExceeded, got {err:?}"
    );

    // Exactly `MAX_DEPTH` containers succeeds.
    let mut ok_val = Value::from("leaf");
    for _ in 0..MAX_DEPTH {
        let mut obj = Object::new();
        obj.insert("nested", ok_val);
        ok_val = Value::Object(obj);
    }
    assert!(transform_document(ok_val, &TransformOptions::default()).is_ok());
}
