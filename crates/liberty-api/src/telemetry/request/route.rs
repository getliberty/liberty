//! [`RouteFacts`]: what request telemetry knows about the route a request
//! matched, from the endpoint registry alone: its template (a `'static`
//! attribute value), its endpoint family, where its `{project}` and
//! `{dataset}` segments are.
//!
//! Built once per process from the endpoint registry (compile once,
//! run many); a request finds its row by axum's `MatchedPath` in one hash
//! lookup, `O(template length)`, no allocation.

use std::collections::HashMap;
use std::sync::LazyLock;

use axum::extract::{MatchedPath, Request};

use crate::framework::EndpointSpec;
use crate::routes::{EndpointFamily, registered};

/// Every registered route's facts, by template.
static ROUTES: LazyLock<HashMap<&'static str, RouteFacts>> = LazyLock::new(|| {
    registered()
        .map(|(family, spec)| (spec.path, RouteFacts::new(family, spec)))
        .collect()
});

/// What request telemetry knows about one route.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RouteFacts {
    /// The route template (`/{version}/data/query/{dataset}`): `http.route`.
    pub(crate) template: &'static str,
    /// Its endpoint family: `liberty.endpoint.family`.
    pub(crate) family: EndpointFamily,
    /// The position of its `{project}` path segment, if it has one.
    project: Option<usize>,
    /// The position of its `{dataset}` path segment, if it has one.
    dataset: Option<usize>,
}

impl RouteFacts {
    fn new(family: EndpointFamily, spec: &EndpointSpec) -> Self {
        Self {
            template: spec.path,
            family,
            project: position(spec.path, "{project}"),
            dataset: position(spec.path, "{dataset}"),
        }
    }

    /// The facts of the route `request` matched; `None` when it matched
    /// none (the router's fallback).
    pub(crate) fn of(request: &Request) -> Option<Self> {
        let matched = request.extensions().get::<MatchedPath>()?;
        ROUTES.get(matched.as_str()).copied()
    }

    /// The `{project}` segment of `path` (this route's request path), as
    /// sent: unvalidated, percent-encoding included.
    pub(crate) fn project<'a>(&self, path: &'a str) -> Option<&'a str> {
        segment(path, self.project?)
    }

    /// The `{dataset}` segment of `path`, as [`Self::project`] reads it.
    pub(crate) fn dataset<'a>(&self, path: &'a str) -> Option<&'a str> {
        segment(path, self.dataset?)
    }
}

/// The position of the segment `name` in `template`.
fn position(template: &str, name: &str) -> Option<usize> {
    template.split('/').position(|segment| segment == name)
}

/// Segment `at` of `path`. `O(at)`.
fn segment(path: &str, at: usize) -> Option<&str> {
    path.split('/').nth(at)
}

#[cfg(test)]
mod tests {
    use super::{ROUTES, RouteFacts};
    use crate::routes::{EndpointFamily, registered};

    fn facts(template: &str) -> RouteFacts {
        ROUTES[template]
    }

    #[test]
    fn every_registered_route_has_its_facts() {
        for (family, spec) in registered() {
            assert_eq!(facts(spec.path).family, family, "{}", spec.path);
        }
    }

    #[test]
    fn tenant_segments_are_read_from_the_request_path() {
        let query = facts("/{version}/data/query/{dataset}");
        assert_eq!(query.family, EndpointFamily::Data);
        assert_eq!(query.project("/v1/data/query/production"), None);
        assert_eq!(
            query.dataset("/v1/data/query/production"),
            Some("production")
        );
        let image = facts("/images/{project}/{dataset}/{*file}");
        let path = "/images/p1/d1/a-1x1.png";
        assert_eq!(
            (image.project(path), image.dataset(path)),
            (Some("p1"), Some("d1"))
        );
    }
}
