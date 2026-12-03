//! Asset ids and CDN paths: round trips and refusals.

use liberty_core::{
    AssetFamily, AssetHash, AssetId, AssetIdError, AssetKind, CdnAssetId, CdnPath, DatasetName,
    DocumentId, Extension, ProjectId, Sha1Hex, Sha256Hex,
};
use proptest::prelude::*;

const SHA1: &str = "928ac96d53b0c9049836c86ff25fd3c009039a16";

fn project(text: &str) -> ProjectId {
    text.parse().unwrap()
}

fn dataset(text: &str) -> DatasetName {
    text.parse().unwrap()
}

fn sha1s() -> impl Strategy<Value = Sha1Hex> {
    any::<[u8; 20]>().prop_map(Sha1Hex::from_bytes)
}

fn kinds() -> impl Strategy<Value = AssetKind> {
    prop_oneof![
        Just(AssetKind::File),
        (1..=u32::MAX, 1..=u32::MAX).prop_map(|(width, height)| AssetKind::Image { width, height }),
    ]
}

fn ids() -> impl Strategy<Value = AssetId> {
    (kinds(), sha1s(), "[a-z0-9]{1,32}").prop_map(|(kind, sha1, extension)| AssetId {
        kind,
        sha1,
        extension: extension.parse().unwrap(),
    })
}

#[test]
fn image_id_round_trips() {
    let text = format!("image-{SHA1}-1200x966-jpg");
    let id: AssetId = text.parse().unwrap();
    assert_eq!(
        id.kind,
        AssetKind::Image {
            width: 1200,
            height: 966
        }
    );
    assert_eq!(id.sha1.to_string(), SHA1);
    assert_eq!(id.extension.as_str(), "jpg");
    assert_eq!(id.to_string(), text);
    assert_eq!(id.document_id(), text.parse::<DocumentId>().unwrap());
}

#[test]
fn file_id_round_trips() {
    let text = format!("file-{SHA1}-pdf");
    let id: AssetId = text.parse().unwrap();
    assert_eq!(id.kind, AssetKind::File);
    assert_eq!(id.to_string(), text);
    assert_eq!(id.file_name(), format!("{SHA1}.pdf"));
}

#[test]
fn rejects_uppercase_or_short_sha1() {
    let upper = SHA1.to_uppercase();
    let short = &SHA1[..39];
    for bad in [
        format!("image-{upper}-10x10-jpg"),
        format!("image-{short}-10x10-jpg"),
        format!("image-{SHA1}0-10x10-jpg"),
        format!("file-{short}-pdf"),
        "image-Mixed1Case2Hash-20x30-jpg".to_owned(),
    ] {
        assert!(
            matches!(bad.parse::<AssetId>(), Err(AssetIdError::NotSha1(_))),
            "{bad}"
        );
    }
    assert!(upper.parse::<Sha1Hex>().is_err());
    assert!(short.parse::<Sha1Hex>().is_err());
}

#[test]
fn rejects_malformed_ids() {
    for bad in [
        "",
        "image",
        "image-abc-10x10",
        "image-abc-10x10-jpg-extra",
        "image--10x10-jpg",
        "image-abc-10-jpg",
        "image-abc-0x10-jpg",
        "image-abc-010x10-jpg",
        "image-abc-10xten-jpg",
        "image-abc-10x10-JPG",
        "image-a.c-10x10-jpg",
        "file-abc-10x10-pdf",
        "file-abc-",
        "video-abc-mp4",
    ] {
        assert!(
            matches!(bad.parse::<CdnAssetId>(), Err(AssetIdError::Malformed(_))),
            "{bad}"
        );
    }
    let long_extension = format!("file-{SHA1}-{}", "x".repeat(33));
    assert!(long_extension.parse::<AssetId>().is_err());
}

#[test]
fn lenient_ids_keep_any_word_hash_and_narrow_to_sha1_only_when_it_is_one() {
    let lenient: CdnAssetId = "image-Word_Hash_42-40x20-jpg".parse().unwrap();
    assert_eq!(lenient.hash.as_str(), "Word_Hash_42");
    assert!(matches!(
        AssetId::try_from(lenient),
        Err(AssetIdError::NotSha1(_))
    ));
    let strict: AssetId = format!("image-{SHA1}-1x1-png").parse().unwrap();
    let widened = CdnAssetId::from(strict.clone());
    assert_eq!(widened.to_string(), strict.to_string());
    assert_eq!(AssetId::try_from(widened).unwrap(), strict);
    assert!(AssetHash::new("a-b").is_err());
}

#[test]
fn files_path_has_no_dimensions() {
    let id: AssetId = format!("file-{SHA1}-pdf").parse().unwrap();
    let path = id.cdn_path(&project("p1"), &dataset("production"));
    assert_eq!(path, format!("/files/p1/production/{SHA1}.pdf"));
    let parsed = CdnPath::parse(&path).unwrap();
    assert_eq!(parsed.asset.kind, AssetKind::File);
    for bad in [
        format!("/files/p1/production/{SHA1}-10x10.pdf"),
        format!("/images/p1/production/{SHA1}.pdf"),
    ] {
        assert!(CdnPath::parse(&bad).is_err(), "{bad}");
    }
}

#[test]
fn vanity_suffix_is_kept_only_for_download_name() {
    let id: AssetId = format!("image-{SHA1}-1x1-png").parse().unwrap();
    let plain = id.cdn_path(&project("p1"), &dataset("my-data_set"));
    let vanity = format!("{plain}/cute-cat.png");
    let parsed = CdnPath::parse(&vanity).unwrap();
    assert_eq!(parsed.vanity.as_deref(), Some("cute-cat.png"));
    assert_eq!(parsed.asset, CdnAssetId::from(id.clone()));
    assert_eq!(parsed.to_string(), vanity);
    assert_eq!(CdnPath::parse(&plain).unwrap().asset, parsed.asset);
    assert!(
        !id.cdn_path(&project("p1"), &dataset("my-data_set"))
            .contains("cute")
    );
}

#[test]
fn rejects_malformed_paths() {
    for bad in [
        "",
        "/images/p1/production",
        "/images/p1/production/abc.png",
        "/images/P1/production/abc-1x1.png",
        "/images/p1/Production/abc-1x1.png",
        "/images/p1/-prod/abc-1x1.png",
        "/images/p1/production/abc-1x1.png/",
        "/images/p1/production/abc-1x1.png/a/b",
        "/images//production/abc-1x1.png",
        "/media-libraries/lib/images/abc-1x1.png",
        "/images/canvases/c1/abc-1x1.png",
        "images/p1/production/abc-1x1.png",
    ] {
        assert!(
            matches!(CdnPath::parse(bad), Err(AssetIdError::MalformedPath { .. })),
            "{bad}"
        );
    }
}

#[test]
fn sha256_round_trips_as_lowercase_hex() {
    let text = "ab".repeat(32);
    let digest: Sha256Hex = text.parse().unwrap();
    assert_eq!(digest.to_string(), text);
    assert_eq!(digest.as_bytes(), &[0xab; 32]);
    assert!(text[..63].parse::<Sha256Hex>().is_err());
    assert!("AB".repeat(32).parse::<Sha256Hex>().is_err());
    assert!(Extension::new("").is_err());
}

#[test]
fn bin_is_the_valid_extension_bin() {
    assert_eq!(Extension::bin(), Extension::new("bin").unwrap());
    assert_eq!(Extension::bin().as_str(), "bin");
}

#[test]
fn asset_file_names_reject_invalid_inputs() {
    for (family, bad) in [
        (AssetFamily::Image, ""),
        (AssetFamily::Image, "no-extension"),
        (AssetFamily::Image, &format!("{SHA1}.jpg")),
        (AssetFamily::Image, &format!("{SHA1}-0x10.jpg")),
        (AssetFamily::Image, &format!("{SHA1}-010x10.jpg")),
        (AssetFamily::Image, &format!("{SHA1}-10x10.JPG")),
        (AssetFamily::File, ""),
        (AssetFamily::File, &format!("{SHA1}-10x10.pdf")),
        (AssetFamily::File, &format!("{SHA1}.")),
        (AssetFamily::File, &format!("{SHA1}.PDF")),
    ] {
        assert!(
            matches!(
                AssetId::from_file_name(family, bad),
                Err(AssetIdError::Malformed(_))
            ),
            "{family:?} {bad}"
        );
    }
    assert!(matches!(
        AssetId::from_file_name(AssetFamily::Image, "Word_Hash_42-10x20.jpg"),
        Err(AssetIdError::NotSha1(_))
    ));
    assert!(matches!(
        AssetId::from_file_name(AssetFamily::File, &format!("{}.pdf", SHA1.to_uppercase())),
        Err(AssetIdError::NotSha1(_))
    ));
}

proptest! {
    /// Any `AssetId`, even with zero dimensions (its fields are public),
    /// spells a document id that the document id parser accepts.
    #[test]
    fn every_asset_id_is_a_valid_document_id(
        sha1 in sha1s(),
        width in any::<u32>(),
        height in any::<u32>(),
        extension in "[a-z0-9]{1,32}",
    ) {
        let id = AssetId {
            kind: AssetKind::Image { width, height },
            sha1,
            extension: extension.parse().unwrap(),
        };
        prop_assert_eq!(id.to_string().parse::<DocumentId>().unwrap(), id.document_id());
    }

    #[test]
    fn asset_ids_round_trip(id in ids()) {
        let text = id.to_string();
        prop_assert_eq!(text.parse::<AssetId>().unwrap(), id.clone());
        prop_assert_eq!(id.document_id().to_string(), text.clone());
        prop_assert_eq!(text.parse::<DocumentId>().unwrap(), id.document_id());
    }

    #[test]
    fn asset_file_names_parse_to_ids(id in ids()) {
        let file_name = id.file_name();
        let parsed = AssetId::from_file_name(id.kind.family(), &file_name).unwrap();
        prop_assert_eq!(parsed, id);
    }

    #[test]
    fn cdn_path_parse_inverts_build(
        id in ids(),
        project_id in "[a-z0-9]{1,32}",
        dataset_name in "~?[a-z0-9][a-zA-Z0-9_-]{0,63}",
    ) {
        let (project_id, dataset_name) = (project(&project_id), dataset(&dataset_name));
        let path = id.cdn_path(&project_id, &dataset_name);
        let parsed = CdnPath::parse(&path).unwrap();
        prop_assert_eq!(&parsed.project, &project_id);
        prop_assert_eq!(&parsed.dataset, &dataset_name);
        prop_assert_eq!(parsed.vanity.as_deref(), None);
        prop_assert_eq!(parsed.to_string(), path);
        prop_assert_eq!(AssetId::try_from(parsed.asset).unwrap(), id);
    }
}
