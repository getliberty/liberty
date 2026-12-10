//! Asset documents as uploads build them (M4 Task A9): the wire fields,
//! their order, and where `url` and `extension` come from.

use liberty_value::Value;
use liberty_wire::{AssetSource, UploadParams};

use crate::upload::harness::{CDN, Harness, dataset, document, file, image, text};
use crate::upload::png::{noisy, png};

fn keys(value: &Value) -> Vec<&str> {
    value
        .as_object()
        .expect("an object")
        .keys()
        .map(liberty_value::Str::as_str)
        .collect()
}

fn all_params() -> UploadParams {
    UploadParams {
        filename: Some("sunset.png".into()),
        label: Some("l".into()),
        title: Some("Sunset".into()),
        description: Some("d".into()),
        credit_line: Some("c".into()),
        source: Some(AssetSource {
            id: "abc".into(),
            name: Some("unsplash".into()),
            url: Some("https://unsplash.com/photos/abc".into()),
        }),
        ..UploadParams::default()
    }
}

#[tokio::test]
async fn image_asset_document_has_wire_fields() {
    let h = Harness::new().await;
    let bytes = noisy(40, 20);
    let ds = dataset("p1", "production");
    let outcome = h
        .upload(&ds, image(all_params()), bytes.clone())
        .await
        .unwrap();
    let doc = document(&outcome).0;
    assert_eq!(text(doc, "_type"), "sanity.imageAsset");
    assert_eq!(text(doc, "assetId"), text(doc, "sha1hash"));
    assert_eq!(
        doc.get("size").and_then(Value::as_f64),
        Some(f64::from(u32::try_from(bytes.len()).unwrap()))
    );
    assert_eq!(text(doc, "originalFilename"), "sunset.png");
    assert_eq!(keys(doc.get("source").unwrap()), ["id", "name", "url"]);
    let metadata = doc.get("metadata").unwrap();
    assert_eq!(text(metadata, "_type"), "sanity.imageMetadata");
    let dimensions = metadata.get("dimensions").unwrap();
    assert_eq!(text(dimensions, "_type"), "sanity.imageDimensions");
    assert_eq!(
        keys(dimensions),
        ["_type", "width", "height", "aspectRatio"]
    );
    let palette = metadata.get("palette").unwrap();
    assert_eq!(text(palette, "_type"), "sanity.imagePalette");
    let swatch = palette.get("dominant").expect("a dominant swatch");
    assert_eq!(
        keys(swatch),
        ["_type", "background", "foreground", "population", "title"]
    );
}

#[tokio::test]
async fn key_order_is_stable() {
    let h = Harness::new().await;
    let ds = dataset("p1", "production");
    let outcome = h
        .upload(&ds, image(all_params()), noisy(8, 8))
        .await
        .unwrap();
    let doc = document(&outcome).0;
    assert_eq!(
        keys(doc),
        [
            "_id",
            "_type",
            "assetId",
            "sha1hash",
            "extension",
            "mimeType",
            "size",
            "originalFilename",
            "path",
            "url",
            "label",
            "title",
            "description",
            "creditLine",
            "source",
            "metadata",
        ]
    );
    assert_eq!(
        keys(doc.get("metadata").unwrap()),
        [
            "_type",
            "dimensions",
            "hasAlpha",
            "isOpaque",
            "lqip",
            "blurHash",
            "thumbHash",
            "palette"
        ]
    );
    let bytes = b"just text".to_vec();
    let outcome = h
        .upload(&ds, file("text/plain", UploadParams::default()), bytes)
        .await
        .unwrap();
    assert_eq!(
        keys(document(&outcome).0),
        [
            "_id",
            "_type",
            "assetId",
            "sha1hash",
            "extension",
            "mimeType",
            "size",
            "path",
            "url"
        ]
    );
}

#[tokio::test]
async fn document_url_is_the_configured_cdn_base_and_path() {
    let h = Harness::new().await;
    let ds = dataset("p1", "production");
    let outcome = h
        .upload(&ds, image(UploadParams::default()), noisy(30, 10))
        .await
        .unwrap();
    let doc = document(&outcome).0;
    let sha1 = text(doc, "sha1hash");
    let path = format!("images/p1/production/{sha1}-30x10.png");
    assert_eq!(text(doc, "path"), path);
    assert_eq!(text(doc, "url"), format!("{CDN}/{path}"));
}

#[tokio::test]
async fn extension_comes_from_sniffed_format_for_images() {
    let h = Harness::new().await;
    let request = liberty_assets::UploadRequest {
        declared_type: Some("image/jpeg".parse().unwrap()),
        ..image(UploadParams {
            filename: Some("photo.jpeg".into()),
            ..UploadParams::default()
        })
    };
    let bytes = png(4, 4, |_, _| [1, 2, 3]);
    let outcome = h
        .upload(&dataset("p1", "production"), request, bytes)
        .await
        .unwrap();
    let doc = document(&outcome).0;
    assert_eq!(text(doc, "extension"), "png");
    assert_eq!(text(doc, "mimeType"), "image/png");
    assert!(text(doc, "_id").ends_with("-4x4-png"));
}
