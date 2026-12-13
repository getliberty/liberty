//! The access family's routes.

use liberty_manage::access_requests::{Create, Mine, State};

use liberty_manage::tokens;

use super::{check, requests, robots};
use crate::framework::{AuthNeed, EndpointSpec, Scope};

const V: Scope = Scope::Versioned;

pub(in crate::routes) const ENDPOINTS: &[EndpointSpec] = &[
    EndpointSpec::route(
        "/{version}/access/{resourceType}/{resourceId}/user-permissions/me/check",
        V,
        AuthNeed::management::<liberty_manage::permissions::Check>(),
        check::route,
    ),
    EndpointSpec::route(
        "/{version}/access/requests/me",
        V,
        AuthNeed::management::<Mine>(),
        requests::mine_route,
    ),
    EndpointSpec::route(
        "/{version}/access/{resourceType}/{resourceId}/requests",
        V,
        AuthNeed::management::<Create>(),
        requests::create_route,
    ),
    EndpointSpec::route(
        "/{version}/access/{resourceType}/{resourceId}/requests/state",
        V,
        AuthNeed::management::<State>(),
        requests::state_route,
    ),
    EndpointSpec::route(
        "/{version}/access/{resourceType}/{resourceId}/robots",
        V,
        AuthNeed::management_collection::<tokens::List, tokens::Create>(),
        robots::collection_route,
    ),
    EndpointSpec::route(
        "/{version}/access/{resourceType}/{resourceId}/robots/{robot}",
        V,
        AuthNeed::management::<tokens::Delete>(),
        robots::item_route,
    ),
    EndpointSpec::route(
        "/{version}/access/robots/me/rotate",
        V,
        AuthNeed::management::<tokens::Rotate>(),
        robots::rotate_route,
    ),
    EndpointSpec::route(
        "/{version}/access/{resourceType}/{resourceId}/roles",
        V,
        AuthNeed::management::<tokens::RoleList>(),
        robots::roles_route,
    ),
];
