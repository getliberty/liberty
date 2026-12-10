//! Zero-decode guarantee (Q10) and `--rehash-mismatched-assets` policy (Q5)
//! for provenance uploads.

use liberty_assets::{AssetError, AssetProvenance, ExportedAssetFields};
use liberty_core::AssetId;
use liberty_wire::UploadParams;

use super::{image_with_provenance, parse_object};
use crate::upload::harness::{Harness, dataset, digests, document, image, text};
use crate::upload::png::noisy;

#[tokio::test]
async fn rehash_accepts_mismatched_bytes_under_computed_id() {
    let h = Harness::new().await;
    let ds = dataset("p1", "production");
    let bytes = noisy(14, 10);
    let sha1 = digests(&bytes).sha1;
    let fields = ExportedAssetFields::from_object(&parse_object(
        r#"{"label":"rehashed","altText":"svg after sanitization"}"#,
    ));
    let named: AssetId = format!("image-{}-20x20-png", digests(b"named").sha1)
        .parse()
        .unwrap();
    let outcome = h
        .upload(
            &ds,
            image_with_provenance(AssetProvenance::rehash(named, fields)),
            bytes,
        )
        .await
        .unwrap();
    let (doc, is_new) = document(&outcome);
    assert!(is_new);
    assert_eq!(text(doc, "_id"), format!("image-{sha1}-14x10-png"));
    assert_eq!(text(doc, "label"), "rehashed");
    assert_eq!(text(doc, "altText"), "svg after sanitization");
    assert_eq!(h.pool.total_admitted(), 0, "rehash still decodes nothing");
}

#[tokio::test]
async fn rehash_refuses_another_extension() {
    let h = Harness::new().await;
    let ds = dataset("p1", "production");
    let bytes = noisy(14, 10);
    let named: AssetId = format!("image-{}-14x10-jpg", digests(&bytes).sha1)
        .parse()
        .unwrap();
    let provenance = AssetProvenance::rehash(named, ExportedAssetFields::empty());
    let refused = h
        .upload(&ds, image_with_provenance(provenance), bytes)
        .await
        .unwrap_err();
    assert!(
        matches!(&refused, AssetError::IdMismatch { computed, .. }
            if computed.extension.as_str() == "png"),
        "{refused:?}"
    );
}

#[tokio::test]
async fn provenance_upload_decodes_nothing() {
    let h = Harness::new().await;
    let ds = dataset("p1", "production");

    // Control: a normal HTTP upload enters the compute pool once.
    let http_bytes = noisy(16, 16);
    let before_http = h.pool.total_admitted();
    h.upload(&ds, image(UploadParams::default()), http_bytes)
        .await
        .unwrap();
    assert_eq!(
        h.pool.total_admitted() - before_http,
        1,
        "control HTTP upload must increment compute pool admissions"
    );

    // Provenance upload of a brand-new image enters the compute pool zero times.
    let prov_bytes = noisy(18, 14);
    let prov_id: AssetId = format!("image-{}-18x14-png", digests(&prov_bytes).sha1)
        .parse()
        .unwrap();
    let before_prov = h.pool.total_admitted();
    let outcome = h
        .upload(
            &ds,
            image_with_provenance(AssetProvenance::exact(
                prov_id,
                ExportedAssetFields::empty(),
            )),
            prov_bytes,
        )
        .await
        .unwrap();
    assert!(document(&outcome).1);
    assert_eq!(
        h.pool.total_admitted() - before_prov,
        0,
        "provenance upload must perform zero image decodes (Q10)"
    );

    // Even with a closed compute pool, provenance uploads succeed while HTTP uploads shed.
    h.pool.close();
    let closed_prov_bytes = noisy(22, 10);
    let closed_prov_id: AssetId = format!("image-{}-22x10-png", digests(&closed_prov_bytes).sha1)
        .parse()
        .unwrap();
    h.upload(
        &ds,
        image_with_provenance(AssetProvenance::exact(
            closed_prov_id,
            ExportedAssetFields::empty(),
        )),
        closed_prov_bytes,
    )
    .await
    .expect("provenance upload never touches compute pool");
    let closed_http_err = h
        .upload(&ds, image(UploadParams::default()), noisy(10, 12))
        .await
        .unwrap_err();
    assert!(
        matches!(closed_http_err, AssetError::Busy),
        "HTTP upload should fail on closed pool, got {closed_http_err:?}"
    );
}
