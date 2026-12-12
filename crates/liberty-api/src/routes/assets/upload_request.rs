//! [`UploadHead`]: the typed upload request read from the request head
//! (the API version, the `{kind}` and `{dataset}` segments, the query
//! string and `Content-Type`), before any of the body is read.

use headers::{ContentType, HeaderMapExt as _};
use http::request::Parts;
use liberty_assets::{UploadKind, UploadRequest};
use liberty_core::{ApiVersion, DatasetName};
use liberty_wire::UploadParams;

use crate::error::{ApiError, BadRequestKind};
use crate::extract::{self, RawQuery, from_parts_extractor, param};

/// The upload the request head asks for.
pub(super) struct UploadHead {
    /// The request's API version.
    pub(super) version: ApiVersion,
    /// The dataset uploaded into.
    pub(super) dataset: DatasetName,
    /// The kind, the parameters and the declared type.
    pub(super) request: UploadRequest,
}

from_parts_extractor!(UploadHead, |parts| {
    let extract::ApiVersion(version) = extract::ApiVersion::from_parts(parts)?;
    let extract::DatasetName(dataset) = extract::DatasetName::from_parts(parts)?;
    let kind = kind(parts)?;
    let RawQuery(pairs) = RawQuery::from_parts(parts);
    let declared = parts
        .headers
        .typed_try_get::<ContentType>()
        .map_err(|error| ApiError::BadRequest {
            kind: BadRequestKind::Validation,
            description: format!("invalid Content-Type header: {error}"),
        })?;
    let request = build_upload_request(kind, declared, &pairs)?;
    Ok(Self {
        version,
        dataset,
        request,
    })
});

/// Builds an HTTP [`UploadRequest`]: always sets `provenance: None` so no
/// query parameter or header can ever reach import provenance.
fn build_upload_request(
    kind: UploadKind,
    declared: Option<ContentType>,
    pairs: &[(String, String)],
) -> Result<UploadRequest, ApiError> {
    let params = UploadParams::parse(pairs)?;
    Ok(UploadRequest {
        kind,
        declared_type: declared.map(Into::into),
        params,
        provenance: None,
    })
}

/// `images` or `files`; any other `{kind}` is an asset endpoint Sanity has
/// and Liberty does not serve (501, as before uploads were served).
fn kind(parts: &Parts) -> Result<UploadKind, ApiError> {
    match param(parts, "kind")?.as_str() {
        "images" => Ok(UploadKind::Image),
        "files" => Ok(UploadKind::File),
        _ => Err(ApiError::NotImplemented {
            method: parts.method.clone(),
            path: parts.uri.path().to_owned(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn http_upload_request_never_sets_provenance() {
        let pairs: Vec<(String, String)> = [
            ("provenance", "1"),
            (
                "expected",
                "image-0000000000000000000000000000000000000000-1x1-png",
            ),
            (
                "expectedId",
                "image-0000000000000000000000000000000000000000-1x1-png",
            ),
            ("_createdAt", "2020-01-01T00:00:00Z"),
            ("_updatedAt", "2020-01-01T00:00:00Z"),
            ("altText", "spoofed"),
            ("metadata", r#"{"lqip":"spoofed"}"#),
            ("label", "ok"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
        for kind in [UploadKind::Image, UploadKind::File] {
            let req = build_upload_request(kind, None, &pairs).unwrap();
            assert!(
                req.provenance.is_none(),
                "HTTP {kind:?} upload must never carry provenance"
            );
            assert_eq!(req.params.label.as_deref(), Some("ok"));
        }
    }
}
