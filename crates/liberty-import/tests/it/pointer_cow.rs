//! Copy-on-write sharing and minor edge-case tests for `transform_document`.

use liberty_core::ProjectId;
use liberty_import::{TransformOptions, transform_document};
use liberty_value::Value;

#[test]
fn untouched_document_and_subtrees_share_storage_via_cow() {
    let doc: Value = r#"{
        "_id": "post-1",
        "_type": "post",
        "unchangedObj": {"a": 1, "b": [1, 2, 3]},
        "unchangedArr": [{"x": "y"}, {"z": "w"}],
        "alreadyCleanRef": {"_ref": "target-1", "_type": "reference", "_projectId": "proj1"}
    }"#
    .parse()
    .unwrap();
    let target: ProjectId = "proj1".parse().unwrap();
    let opts = TransformOptions {
        target_project_id: Some(&target),
        skip_cross_dataset_references: false,
        literal_cdn_hosts: &["cdn.example.test"],
        rehashed_assets: None,
    };

    let (transformed, report) = transform_document(doc.clone(), &opts).unwrap();
    // Whole document shares storage (zero rebuild when nothing changed).
    assert!(transformed.ptr_eq(&doc));
    // `_projectId` already matched `target`, so `cleaned_references` stays 0.
    assert_eq!(report.cleaned_references, 0);
}

#[test]
fn counts_trailing_dot_cdn_host_and_handles_dropped_sibling_next_to_pointer() {
    let sha1 = "928ac96d53b0c9049836c86ff25fd3c009039a16";
    let doc: Value = format!(
        r#"{{
            "_id": "p2",
            "_type": "post",
            "url": "https://cdn.example.test./images/p/d/{sha1}-10x10.jpg",
            "img": {{
                "_sanityAsset": "image@file://./images/{sha1}-10x10.jpg",
                "droppedRef": {{"_ref": "other", "_dataset": "other"}}
            }}
        }}"#
    )
    .parse()
    .unwrap();
    let opts = TransformOptions {
        target_project_id: None,
        skip_cross_dataset_references: true,
        literal_cdn_hosts: &["cdn.example.test"],
        rehashed_assets: None,
    };

    let (transformed, report) = transform_document(doc, &opts).unwrap();
    assert_eq!(report.literal_cdn_urls, 1);
    assert_eq!(report.dropped_cross_dataset_references, 1);
    // Because the only sibling was dropped, `img` gets `_type: "image"` alongside `asset`.
    let img = transformed.get("img").unwrap();
    assert_eq!(img.get("_type").and_then(Value::as_str), Some("image"));
    assert_eq!(
        img.get("asset")
            .and_then(|v| v.get("_ref"))
            .and_then(Value::as_str),
        Some(format!("image-{sha1}-10x10-jpg").as_str())
    );
}

#[test]
fn rehash_only_changes_local_asset_references() {
    use liberty_core::Sha1Hex;
    use serde_json::json;

    let old = format!("image-{}-2x3-svg", Sha1Hex::from_bytes([1; 20]));
    let new = format!("image-{}-4x5-svg", Sha1Hex::from_bytes([2; 20]));
    let reference = json!({"_type":"reference", "_ref":old});
    let source = json!({
        "_id":"post", "_type":"post",
        "nested":[{"_key":"k", "_weak":true, "_type":"customRef", "_ref":old}, {"_ref":old}],
        "_system":{"base":reference},
        "other":{"_type":"crossDatasetReference", "_dataset":"other", "_ref":old},
        "project":{"_type":"reference", "_projectId":"another", "_ref":old},
        "global":{"_type":"globalDocumentReference", "_ref":format!("dataset:project.d1:{old}")},
        "similar":{"_type":"reference", "_ref":old.replace("2x3", "02x03")},
        "literal":old,
    });
    let doc: Value = source.to_string().parse().unwrap();
    // Swapped file contents must resolve exactly once in either direction.
    let map = [
        (old.parse().unwrap(), new.parse().unwrap()),
        (new.parse().unwrap(), old.parse().unwrap()),
    ]
    .into();
    let opts = TransformOptions {
        rehashed_assets: Some(&map),
        ..TransformOptions::default()
    };
    let (result, summary) = transform_document(doc, &opts).unwrap();
    let unchanged: Value = reference.to_string().parse().unwrap();
    let (clean, report) =
        transform_document(unchanged.clone(), &TransformOptions::default()).unwrap();
    assert!(clean.ptr_eq(&unchanged));
    assert!(!report.changed());

    let mut expected = source;
    expected["nested"][0]["_ref"] = json!(new);
    expected["nested"][1] = json!({"_type":"reference", "_ref":new});
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&result.to_json_string()).unwrap(),
        expected
    );
    assert_eq!(summary.cleaned_references, 2);
}
