//! The endpoint registry: the one table of endpoint families, and the
//! router built from it. Adding an endpoint is adding a row to its
//! family's `ENDPOINTS`; adding a family is adding it here.

use std::sync::Arc;

use axum::Router;
use axum::extract::Request;
use axum::middleware::from_fn;
use axum::routing::any;

use super::{
    access, assets, auth, cdn, collaboration, comments, cors, data, graphql, health, history,
    hooks, inert, invitations, organizations, presence, projects, users,
};

use crate::framework::{
    EndpointSpec, Handler, apply_method_fallback, enforce, not_implemented, scoped,
};
use crate::middleware::body_deadline::grow_with_body;
use crate::middleware::compression;
use crate::state::AppState;

/// An endpoint family: one module of `routes`, one `ENDPOINTS` table, and
/// the value of `liberty.endpoint.family` on the request instruments.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum EndpointFamily {
    Access,
    Health,
    Data,
    History,
    Collaboration,
    Comments,
    Organizations,
    Projects,
    Cors,
    Hooks,
    Invitations,
    Users,
    Auth,
    Assets,
    Cdn,
    Graphql,
    Presence,
    Inert,
}

impl EndpointFamily {
    /// The family as exported.
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Access => "access",
            Self::Health => "health",
            Self::Data => "data",
            Self::History => "history",
            Self::Collaboration => "collaboration",
            Self::Comments => "comments",
            Self::Organizations => "organizations",
            Self::Projects => "projects",
            Self::Cors => "cors",
            Self::Hooks => "hooks",
            Self::Invitations => "invitations",
            Self::Users => "users",
            Self::Auth => "auth",
            Self::Assets => "assets",
            Self::Cdn => "cdn",
            Self::Graphql => "graphql",
            Self::Presence => "presence",
            Self::Inert => "inert",
        }
    }
}

/// Every endpoint family and its table.
const FAMILIES: &[(EndpointFamily, &[EndpointSpec])] = &[
    (EndpointFamily::Access, access::ENDPOINTS),
    (EndpointFamily::Health, health::ENDPOINTS),
    (EndpointFamily::Data, data::ENDPOINTS),
    (EndpointFamily::History, history::ENDPOINTS),
    (EndpointFamily::Collaboration, collaboration::ENDPOINTS),
    (EndpointFamily::Comments, comments::ENDPOINTS),
    (EndpointFamily::Organizations, organizations::ENDPOINTS),
    (EndpointFamily::Projects, projects::ENDPOINTS),
    (EndpointFamily::Cors, cors::ENDPOINTS),
    (EndpointFamily::Hooks, hooks::ENDPOINTS),
    (EndpointFamily::Invitations, invitations::ENDPOINTS),
    (EndpointFamily::Users, users::ENDPOINTS),
    (EndpointFamily::Auth, auth::ENDPOINTS),
    (EndpointFamily::Assets, assets::ENDPOINTS),
    (EndpointFamily::Cdn, cdn::ENDPOINTS),
    (EndpointFamily::Graphql, graphql::ENDPOINTS),
    (EndpointFamily::Presence, presence::ENDPOINTS),
    (EndpointFamily::Inert, inert::ENDPOINTS),
];

/// Every registered endpoint with its family.
pub(crate) fn registered() -> impl Iterator<Item = (EndpointFamily, &'static EndpointSpec)> {
    FAMILIES
        .iter()
        .flat_map(|(family, specs)| specs.iter().map(move |spec| (*family, spec)))
}

/// The router of every registered endpoint.
pub(crate) fn endpoints(state: &Arc<AppState>) -> Router<Arc<AppState>> {
    let limits = &state.request_limits;
    registered().fold(Router::new(), |router, (_, spec)| {
        let scope = spec.scope;
        match spec.handler {
            Handler::NotImplemented => router.route(
                spec.path,
                scoped(
                    scope,
                    spec.path,
                    any(move |request: Request| not_implemented(scope, request)),
                ),
            ),
            // Auth enforcement runs on handled methods before any
            // unhandled-method 501 fallback, and inside `scoped` host rules.
            // Buffered bodies (`JsonBody`, `Bytes`) stop at the endpoint's
            // own limit; the endpoint chooses compression.
            Handler::Route(route) => {
                let route = enforce(spec.auth, route(), Arc::clone(state));
                let route = apply_method_fallback(route, scope, spec.method_fallback);
                let route = scoped(scope, spec.path, route).layer(spec.body.layer(limits));
                let route = if spec.body.grows_timeout() {
                    route.layer(from_fn(grow_with_body))
                } else {
                    route
                };
                router.route(spec.path, compression::apply(route, spec.compression))
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use crate::framework::{AuthNeed, Compression, Scope};

    /// Compression is chosen by route: the `/data` JSON answers only, never
    /// a listener stream, an asset file or a control endpoint.
    #[test]
    fn only_data_json_endpoints_are_compressed() {
        let compressed: BTreeSet<_> = registered()
            .map(|(_, spec)| spec)
            .filter(|spec| spec.compression == Compression::Gzip)
            .map(|spec| spec.path)
            .collect();
        let expected = BTreeSet::from([
            "/{version}/data/doc/{dataset}/{ids}",
            "/{version}/data/history/{dataset}/documents/{ids}",
            "/{version}/data/history/{dataset}/events/documents/{id}",
            "/{version}/data/history/{dataset}/events/releases/{id}",
            "/{version}/data/mutate/{dataset}",
            "/{version}/data/query/{dataset}",
            "/{version}/data/references/{dataset}/documents/{id}/to",
            "/{version}/projects/{project}/datasets/{dataset}/mutate",
            "/{version}/projects/{project}/datasets/{dataset}/query",
        ]);
        assert_eq!(compressed, expected);
    }

    /// Every M2 endpoint has its own row (501 until its task builds it),
    /// so no wave-2 task edits another's table or the catch-all.
    #[test]
    fn router_registers_every_m2_route() {
        let specs: Vec<_> = registered().map(|(_, spec)| spec).collect();
        for path in [
            "/{version}/data/mutate/{dataset}",
            "/{version}/data/actions/{dataset}",
            "/{version}/data/history/{dataset}/transactions",
            "/{version}/data/history/{dataset}/transactions/{ids}",
            "/{version}/data/history/{dataset}/documents/{ids}",
            "/{version}/data/history/{dataset}/events/documents/{id}",
        ] {
            assert!(
                specs
                    .iter()
                    .any(|spec| spec.path == path && spec.scope == Scope::Dataset),
                "{path}"
            );
        }
    }

    /// Every M5 endpoint family has its own row (501 until its task builds it).
    #[test]
    fn router_registers_every_m5_family() {
        let specs: Vec<_> = registered().map(|(_, spec)| spec).collect();
        let path = "/{version}/comments/{dataset}/setup";
        assert!(
            specs.iter().any(|spec| {
                spec.path == path
                    && spec.scope == Scope::Dataset
                    && matches!(spec.handler, Handler::Route(_))
            }),
            "{path} missing"
        );
    }

    #[test]
    fn every_path_is_registered_once() {
        let paths: Vec<_> = registered()
            .map(|(_, spec)| spec)
            .map(|spec| spec.path)
            .collect();
        let unique: BTreeSet<_> = paths.iter().collect();
        assert_eq!(unique.len(), paths.len());
    }

    #[test]
    fn every_endpoint_declares_its_auth_need() {
        let mut routed = 0usize;
        let mut stubs = 0usize;
        for (_, spec) in registered() {
            match spec.handler {
                Handler::Route(_) => {
                    routed += 1;
                    assert_ne!(
                        spec.auth,
                        AuthNeed::NotImplemented,
                        "routed endpoint {} must declare a real AuthNeed",
                        spec.path
                    );
                }
                Handler::NotImplemented => {
                    stubs += 1;
                    assert_eq!(
                        spec.auth,
                        AuthNeed::NotImplemented,
                        "501 stub {} must use AuthNeed::NotImplemented",
                        spec.path
                    );
                }
            }
        }
        assert!(routed > 0 && stubs > 0);
    }

    #[test]
    fn paths_name_their_segments_by_convention() {
        for (_, spec) in registered() {
            let versioned = spec.path.starts_with("/{version}/");
            let needs_version = matches!(spec.scope, Scope::Versioned | Scope::Dataset);
            assert_eq!(versioned, needs_version, "{}", spec.path);
            if matches!(spec.scope, Scope::Dataset | Scope::Cdn) {
                assert!(spec.path.contains("/{dataset}"), "{}", spec.path);
            }
        }
    }
}
