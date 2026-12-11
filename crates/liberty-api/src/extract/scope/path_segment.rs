//! Typed path segments: `{version}`, `{dataset}` and `{project}`.
//!
//! Convention: every route names its API-version segment `{version}`, its
//! dataset segment `{dataset}` and the project segment of
//! `/projects/{project}/…` `{project}`; these extractors read them by name,
//! so they work whatever position the segment has in the route.

use std::borrow::Cow;
use std::str::Utf8Error;

use axum::extract::MatchedPath;
use http::request::Parts;
use liberty_core::{self as core, ProjectId};
use percent_encoding::percent_decode_str;

use super::project_host::Host;
use crate::error::{ApiError, BadRequestKind, InternalKind, RequiredExtension, Wiring};
use crate::extract::from_parts_extractor;

/// The route parameter holding the API version.
const VERSION_PARAM: &str = "version";
/// The route parameter holding the dataset name.
const DATASET_PARAM: &str = "dataset";
/// The route parameter holding the project id of `/projects/{project}/…`.
const PROJECT_PARAM: &str = "project";
/// The route parameter holding the GraphQL API tag of `…/{dataset}/{tag}`.
const TAG_PARAM: &str = "tag";

/// The `{project}` segment. An invalid id names no project, so it is
/// [`ApiError::ProjectNotFound`].
///
/// **Security (human review):** on a project host (`<h>.<apiHost>`) the
/// path must name `h` itself; another project is
/// [`ApiError::ProjectNotFound`] too. CORS decides by the host project, so
/// without this rule an origin allowed for `h` could read and write
/// another project through `h`. The registry applies this extractor to
/// every route with a `{project}` segment (`routes::registry`), so the
/// rule holds whatever the handler extracts. The global host has no CORS
/// grant, so any project may be named there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProjectPath(pub ProjectId);

/// A [`ProjectPath`] the same-project rule checked against the host, left
/// in the request extensions for the extractor. Only
/// [`CheckedProject::from_rule`] builds one, and only the rule calls it.
#[derive(Debug, Clone)]
pub(crate) struct CheckedProject(ProjectPath);

impl CheckedProject {
    /// What the same-project rule records after [`ProjectPath::check`].
    pub(crate) fn from_rule(checked: ProjectPath) -> Self {
        Self(checked)
    }

    /// The validated project id from the `{project}` segment.
    pub(crate) fn project(&self) -> &ProjectId {
        &self.0.0
    }
}

/// The `/v<apiVersion>` segment, parsed once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApiVersion(pub core::ApiVersion);

/// The `{dataset}` segment, validated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatasetName(pub core::DatasetName);

/// The `{tag}` segment of a GraphQL API path, validated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GraphqlTag(pub core::GraphqlTag);

/// The route parameter `name` as sent: still percent-encoded. Read from
/// the request path at the position `{name}` has in the matched route, so
/// each segment is decoded by the extractor that owns it, with that
/// segment's own error (axum's `RawPathParams` decodes every segment at
/// once and fails them all with one generic message). Every named segment
/// precedes any `{*wildcard}`, so positions line up.
pub(crate) fn raw_param<'p>(parts: &'p Parts, name: &str) -> Result<&'p str, ApiError> {
    raw_segment(matched_route(parts)?, parts.uri.path(), name)
}

/// The route the request matched.
fn matched_route(parts: &Parts) -> Result<&str, ApiError> {
    parts
        .extensions
        .get::<MatchedPath>()
        .map(MatchedPath::as_str)
        .ok_or_else(|| ApiError::missing_layer("raw_param", RequiredExtension::Route))
}

/// The `{name}` segment of `path`, which matched `route`, still
/// percent-encoded.
fn raw_segment<'p>(route: &str, path: &'p str, name: &str) -> Result<&'p str, ApiError> {
    let missing = || {
        ApiError::Internal(InternalKind::Wiring(Wiring::MissingRouteSegment {
            name: name.to_owned(),
        }))
    };
    let index = segment_index(route, name).ok_or_else(missing)?;
    path.split('/').nth(index).ok_or_else(missing)
}

/// The position of the `{name}` segment in `route`: the one reading of
/// how a route names a parameter.
fn segment_index(route: &str, name: &str) -> Option<usize> {
    route.split('/').position(|segment| {
        segment
            .strip_prefix('{')
            .and_then(|inner| inner.strip_suffix('}'))
            == Some(name)
    })
}

/// `raw` percent-decoded, or the UTF-8 error.
pub(crate) fn decode(raw: &str) -> Result<Cow<'_, str>, Utf8Error> {
    percent_decode_str(raw).decode_utf8()
}

/// The value of the route parameter `name`, percent-decoded; invalid
/// UTF-8 in it is 400.
pub(crate) fn param(parts: &Parts, name: &str) -> Result<String, ApiError> {
    param_in(matched_route(parts)?, parts.uri.path(), name)
}

/// [`param`] over a route and the path that matched it.
fn param_in(route: &str, path: &str, name: &str) -> Result<String, ApiError> {
    let raw = raw_segment(route, path, name)?;
    decode(raw)
        .map(Cow::into_owned)
        .map_err(|error| ApiError::BadRequest {
            kind: BadRequestKind::Validation,
            description: format!("invalid UTF-8 in the {{{name}}} path segment {raw:?}: {error}"),
        })
}

impl ApiVersion {
    /// Read from the request's path segments alone (no I/O), so the
    /// extractor's future is ready at once.
    pub(crate) fn from_parts(parts: &Parts) -> Result<Self, ApiError> {
        Ok(Self(param(parts, VERSION_PARAM)?.parse()?))
    }
}

from_parts_extractor!(ApiVersion, Self::from_parts);

impl DatasetName {
    /// Read from the request's path segments alone (no I/O), so the
    /// extractor's future is ready at once.
    pub(crate) fn from_parts(parts: &Parts) -> Result<Self, ApiError> {
        Self::in_path(matched_route(parts)?, parts.uri.path())
    }

    /// The `{dataset}` segment of `path`, which matched `route`, with the
    /// extractor's errors (invalid UTF-8, an invalid name: 400).
    pub(crate) fn in_path(route: &str, path: &str) -> Result<Self, ApiError> {
        Ok(Self(param_in(route, path, DATASET_PARAM)?.parse()?))
    }
}

from_parts_extractor!(DatasetName, Self::from_parts);

impl GraphqlTag {
    pub(crate) fn from_parts(parts: &Parts) -> Result<Self, ApiError> {
        let raw = param(parts, TAG_PARAM)?;
        let tag = raw.parse().map_err(|error| ApiError::BadRequest {
            kind: BadRequestKind::Validation,
            description: format!("invalid GraphQL tag {raw:?}: {error}"),
        })?;
        Ok(Self(tag))
    }
}

from_parts_extractor!(GraphqlTag, Self::from_parts);

impl ProjectPath {
    /// Whether `route` has the `{project}` segment, so the same-project
    /// rule applies to it.
    pub(crate) fn in_route(route: &str) -> bool {
        segment_index(route, PROJECT_PARAM).is_some()
    }

    /// Read from the request's path segments alone (no I/O), so the
    /// extractor's future is ready at once. A request the same-project
    /// rule already checked (`framework::host_rules`) carries its
    /// [`CheckedProject`], so the segment is parsed once per request.
    pub(super) fn from_parts(parts: &Parts) -> Result<Self, ApiError> {
        match parts.extensions.get::<CheckedProject>() {
            Some(CheckedProject(checked)) => Ok(checked.clone()),
            None => Self::check(parts),
        }
    }

    /// The `{project}` segment, parsed and checked against the host now:
    /// never a cached result, so the same-project rule always runs.
    pub(crate) fn check(parts: &Parts) -> Result<Self, ApiError> {
        // Text that is not UTF-8 names no project either.
        let Ok(id) = decode(raw_param(parts, PROJECT_PARAM)?) else {
            return Err(ApiError::ProjectNotFound);
        };
        let project: ProjectId = id
                .parse()
                // A malformed id names no project: each kind is answered as an
                // unknown project (matched per variant, so a new kind needs a decision).
                .map_err(|invalid| match invalid {
                    core::ProjectIdError::Empty
                    | core::ProjectIdError::TooLong
                    | core::ProjectIdError::InvalidCharacter(_) => ApiError::ProjectNotFound,
                })?;
        if Host::from_parts(parts)?
            .project()
            .is_some_and(|host| *host != project)
        {
            return Err(ApiError::ProjectNotFound);
        }
        Ok(Self(project))
    }
}

from_parts_extractor!(ProjectPath, Self::from_parts);

#[cfg(test)]
mod tests {
    use super::ProjectPath;

    #[test]
    fn only_a_whole_project_segment_marks_a_project_route() {
        assert!(ProjectPath::in_route("/v{version}/projects/{project}"));
        assert!(ProjectPath::in_route("/images/{project}/{dataset}/{*file}"));
        assert!(!ProjectPath::in_route("/v{version}/projects"));
        assert!(!ProjectPath::in_route("/x/{projectId}/{project}x"));
    }
}
