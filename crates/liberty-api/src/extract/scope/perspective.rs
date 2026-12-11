//! The `perspective` parameter, resolved once per request with its
//! version-gated rules: the default when it
//! is absent, and whether a release stack is allowed.

use liberty_core::{ApiVersion, Perspective, Policy};

use crate::error::{ApiError, BadRequestKind};

/// The perspective a query reads with: `value` parsed (`previewDrafts` is
/// `drafts`), or the default of `version` when absent. A stack before
/// [`Policy::Perspectives`] or [`Policy::PerspectiveStacks`] answers 400
/// `validationError` with the hosted API's exact message (oracle fixture
/// `query-perspective-list`).
pub(crate) fn resolve(value: Option<&str>, version: ApiVersion) -> Result<Perspective, ApiError> {
    let Some(value) = value else {
        return Ok(Perspective::default_for(version));
    };
    let perspective = value
        .parse::<Perspective>()
        .map_err(|error| invalid(&error))?;
    // Single-keyword perspectives (`raw`, `previewDrafts`, `published`) remain
    // accepted at `v1` for now,
    // awaiting an owner ruling on the four passing `client-unit` v1 cases.
    if matches!(perspective, Perspective::Stack(_)) {
        if !Policy::Perspectives.applies(version) {
            return Err(ApiError::BadRequest {
                kind: BadRequestKind::Validation,
                description: "Perspectives are not supported for this version".to_owned(),
            });
        }
        if !Policy::PerspectiveStacks.applies(version) {
            return Err(ApiError::BadRequest {
                kind: BadRequestKind::Validation,
                description: "Complex perspectives are not supported for this version".to_owned(),
            });
        }
    }
    Ok(perspective)
}

fn invalid(reason: &dyn std::fmt::Display) -> ApiError {
    ApiError::BadRequest {
        kind: BadRequestKind::Validation,
        description: format!("Invalid perspective: {reason}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version(text: &str) -> ApiVersion {
        text.parse().unwrap()
    }

    #[test]
    fn the_default_depends_on_the_api_version() {
        assert_eq!(resolve(None, version("v1")), Ok(Perspective::Raw));
        assert_eq!(resolve(None, version("v2025-02-18")), Ok(Perspective::Raw));
        assert_eq!(
            resolve(None, version("v2025-02-19")),
            Ok(Perspective::Published)
        );
        assert_eq!(resolve(None, version("vX")), Ok(Perspective::Published));
    }

    #[test]
    fn keywords_are_accepted_on_every_version() {
        for v in ["v1", "v2021-06-07", "vX"] {
            assert_eq!(
                resolve(Some("previewDrafts"), version(v)),
                Ok(Perspective::Drafts)
            );
            assert_eq!(resolve(Some("raw"), version(v)), Ok(Perspective::Raw));
        }
    }

    #[test]
    fn stacks_need_2025_02_19() {
        assert!(resolve(Some("rA,drafts"), version("v2025-02-19")).is_ok());
        assert!(resolve(Some("foo,bar"), version("v2025-02-19")).is_ok());
        assert!(resolve(Some("foo"), version("v2025-02-19")).is_ok());
        assert!(resolve(Some("foo,bar"), version("vX")).is_ok());
        let v1_error = resolve(Some("foo,bar"), version("v1")).unwrap_err();
        assert_eq!(v1_error.status(), http::StatusCode::BAD_REQUEST);
        assert_eq!(
            v1_error.to_string(),
            "Perspectives are not supported for this version"
        );
        for v in ["v2021-03-25", "v2025-02-18"] {
            let error = resolve(Some("rA,drafts"), version(v)).unwrap_err();
            assert_eq!(error.status(), http::StatusCode::BAD_REQUEST);
            assert_eq!(
                error.to_string(),
                "Complex perspectives are not supported for this version"
            );
        }
    }

    #[test]
    fn invalid_values_are_400() {
        assert!(resolve(Some("raw,drafts"), version("vX")).is_err());
        assert!(resolve(Some(""), version("vX")).is_err());
    }
}
