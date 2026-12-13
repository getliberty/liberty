//! Asset failures that are not the client's: which ones a client may
//! retry (503) and which are the server's (500).

use http::StatusCode;
use liberty_api::{ApiError, BadRequestKind};
use liberty_assets::{AssetError, BackendKind, BlobError};

fn blob_backend(kind: BackendKind) -> AssetError {
    AssetError::Blob(BlobError::Backend {
        kind,
        source: "private cause".into(),
    })
}

/// A blob store that cannot be reached is momentary: 503 `Overloaded`
/// (with `Retry-After`), so clients and CDNs retry; a blob store that
/// refuses or is misconfigured stays a 500.
#[test]
fn an_unavailable_blob_store_is_a_503_and_other_blob_failures_a_500() {
    let unavailable = ApiError::from(blob_backend(BackendKind::Unavailable));
    assert_eq!(unavailable, ApiError::Overloaded(None));
    assert_eq!(unavailable.status(), StatusCode::SERVICE_UNAVAILABLE);
    for kind in [
        BackendKind::Denied,
        BackendKind::Misconfigured,
        BackendKind::Other,
    ] {
        let error = ApiError::from(blob_backend(kind));
        assert_eq!(
            error.status(),
            StatusCode::INTERNAL_SERVER_ERROR,
            "{kind:?}"
        );
    }
}

/// An upload body that failed to arrive (the client went away, its body
/// read deadline passed) is the client's 400, as on every other route that
/// reads a body; a blob store failure while storing it stays the server's.
#[test]
fn a_failed_upload_body_is_a_400_not_a_blob_store_500() {
    let broken = std::io::Error::new(std::io::ErrorKind::ConnectionReset, "client went away");
    let error = ApiError::from(AssetError::BodyRead(broken));
    assert_eq!(error.status(), StatusCode::BAD_REQUEST);
    assert!(
        matches!(
            error,
            ApiError::BadRequest {
                kind: BadRequestKind::HttpInvalidRequestBody {
                    body_truncated: false
                },
                ..
            }
        ),
        "{error:?}"
    );
}
