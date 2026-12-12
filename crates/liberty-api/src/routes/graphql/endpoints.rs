//! `/v{version}/apis/graphql[/…]` and `/v{version}/graphql/{dataset}/{tag}`
//! endpoint rows.

use liberty_auth::ProjectPermission;

use super::{apis, execute};
use crate::framework::{AuthNeed, BodyLimit, EndpointSpec, Scope};

/// The GraphQL endpoint family.
pub(crate) const ENDPOINTS: &[EndpointSpec] = &[
    EndpointSpec::route(
        "/{version}/apis/graphql",
        Scope::Versioned,
        AuthNeed::Authenticated,
        apis::list_route,
    )
    .fallback_501(),
    EndpointSpec::route(
        "/{version}/apis/graphql/{dataset}/{tag}",
        Scope::Dataset,
        AuthNeed::project_management(ProjectPermission::ManageGraphql, apis::API_COMMANDS),
        apis::item_route,
    )
    .with_body(BodyLimit::Query)
    .fallback_501(),
    EndpointSpec::route(
        "/{version}/apis/graphql/{dataset}/{tag}/validate",
        Scope::Dataset,
        AuthNeed::project_management(ProjectPermission::ManageGraphql, apis::VALIDATE_COMMANDS),
        apis::validate_route,
    )
    .with_body(BodyLimit::Query)
    .fallback_501(),
    EndpointSpec::route(
        "/{version}/graphql/{dataset}/{tag}",
        Scope::Dataset,
        AuthNeed::ReadAccess,
        execute::route,
    )
    .with_body(BodyLimit::Default)
    .fallback_501(),
];
