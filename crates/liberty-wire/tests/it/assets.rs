//! Upload parameter and response DTOs.

use liberty_core::MetaField;
use liberty_wire::{
    AssetSource, MetaSelection, ParamError, UploadParamError, UploadParams, UploadResponse,
};
use serde_json::json;

fn parse(list: &[(&str, &str)]) -> Result<UploadParams, UploadParamError> {
    let pairs: Vec<_> = list
        .iter()
        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
        .collect();
    UploadParams::parse(&pairs)
}

#[test]
fn meta_repeated_keys_and_none() {
    let listed = parse(&[("meta", "palette"), ("meta", "location")]).unwrap();
    assert_eq!(
        listed.meta,
        MetaSelection::Listed(vec![MetaField::Palette, MetaField::Location])
    );
    // `@sanity/client` sends `meta=none` for an empty `extract` list.
    assert_eq!(
        parse(&[("meta", "none")]).unwrap().meta,
        MetaSelection::Listed(vec![])
    );
    assert_eq!(parse(&[]).unwrap().meta, MetaSelection::Default);
}

#[test]
fn source_name_without_source_id_is_400() {
    assert_eq!(
        parse(&[("sourceName", "unsplash")]).unwrap_err(),
        UploadParamError::SourceWithoutId
    );
    let full = parse(&[
        ("sourceId", "abc"),
        ("sourceName", "unsplash"),
        ("sourceUrl", "https://unsplash.com/photos/abc"),
    ])
    .unwrap();
    assert_eq!(
        full.source,
        Some(AssetSource {
            id: "abc".into(),
            name: Some("unsplash".into()),
            url: Some("https://unsplash.com/photos/abc".into()),
        })
    );
}

#[test]
fn unknown_meta_value_is_400() {
    let error = parse(&[("meta", "palette"), ("meta", "colours")]).unwrap_err();
    assert!(
        matches!(
            &error,
            UploadParamError::Param(ParamError::InvalidChoice { name: "meta", value, .. })
                if value == "colours"
        ),
        "{error:?}"
    );
}

#[test]
fn tag_is_accepted_and_ignored() {
    let tagged = parse(&[("tag", "sanity.studio"), ("title", "Sunset")]).unwrap();
    assert_eq!(tagged.tag.as_deref(), Some("sanity.studio"));
    assert_eq!(
        UploadParams {
            tag: None,
            ..tagged
        },
        parse(&[("title", "Sunset")]).unwrap()
    );
}

#[test]
fn text_parameters_are_kept_and_may_occur_once() {
    let parsed = parse(&[
        ("filename", "sunset.jpg"),
        ("label", "l"),
        ("description", "d"),
        ("creditLine", "c"),
    ])
    .unwrap();
    assert_eq!(parsed.filename.as_deref(), Some("sunset.jpg"));
    assert_eq!(parsed.label.as_deref(), Some("l"));
    assert_eq!(parsed.description.as_deref(), Some("d"));
    assert_eq!(parsed.credit_line.as_deref(), Some("c"));
    assert_eq!(
        parse(&[("title", "a"), ("title", "b")]).unwrap_err(),
        UploadParamError::Param(ParamError::Repeated { name: "title" })
    );
}

#[test]
fn response_wraps_the_document() {
    let response = UploadResponse {
        document: json!({"_id": "file-abc-pdf"}),
    };
    assert_eq!(
        serde_json::to_value(&response).unwrap(),
        json!({"document": {"_id": "file-abc-pdf"}})
    );
}
