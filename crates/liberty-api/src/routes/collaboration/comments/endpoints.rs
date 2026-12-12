//! Endpoint table for `/v{v}/collaboration/comments/*` (8 HTTP operations on
//! 6 paths, served on both project and global hosts).

use crate::framework::{AuthNeed, BodyLimit, EndpointSpec, Scope};

use super::{listen, query, reactions, writes};

const V: Scope = Scope::Versioned;

/// Every Comments v2 collaboration endpoint.
pub(crate) const ENDPOINTS: &[EndpointSpec] = &[
    EndpointSpec::route(
        "/{version}/collaboration/comments/query",
        V,
        AuthNeed::Authenticated,
        query::route,
    )
    .with_body(BodyLimit::Query),
    EndpointSpec::route(
        "/{version}/collaboration/comments/listen",
        V,
        AuthNeed::Authenticated,
        listen::route,
    ),
    EndpointSpec::route(
        "/{version}/collaboration/comments",
        V,
        AuthNeed::Authenticated,
        writes::create_route,
    )
    .with_body(BodyLimit::Mutation),
    EndpointSpec::route(
        "/{version}/collaboration/comments/{id}",
        V,
        AuthNeed::Authenticated,
        writes::item_route,
    )
    .with_body(BodyLimit::Mutation),
    EndpointSpec::route(
        "/{version}/collaboration/comments/{id}/reactions",
        V,
        AuthNeed::Authenticated,
        reactions::add_route,
    ),
    EndpointSpec::route(
        "/{version}/collaboration/comments/{id}/reactions/{shortName}",
        V,
        AuthNeed::Authenticated,
        reactions::remove_route,
    ),
];
