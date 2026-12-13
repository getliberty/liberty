//! `/v{version}/users/{…}`: the current user, their key-value settings and
//! user lookups. The current user and their settings are user-wide
//! (`AuthNeed::SignedIn`): a non-member's session reads them on a project
//! host, where Studio then shows its request-access screen.

use super::{by_id, keyvalue, me};
use crate::framework::{AuthNeed, EndpointSpec, Scope};

const V: Scope = Scope::Versioned;

/// The users endpoint family.
pub(crate) const ENDPOINTS: &[EndpointSpec] = &[
    EndpointSpec::route("/{version}/users/me", V, AuthNeed::SignedIn, me::route).fallback_501(),
    EndpointSpec::route(
        "/{version}/users/me/grants",
        V,
        AuthNeed::management::<liberty_manage::permissions::List>(),
        me::grants_route,
    )
    .fallback_501(),
    EndpointSpec::route(
        "/{version}/users/me/keyvalue",
        V,
        AuthNeed::SignedIn,
        keyvalue::put_route,
    )
    .fallback_501(),
    EndpointSpec::route(
        "/{version}/users/me/keyvalue/{keys}",
        V,
        AuthNeed::SignedIn,
        keyvalue::get_route,
    )
    .fallback_501(),
    EndpointSpec::route(
        "/{version}/users/{ids}",
        V,
        AuthNeed::Authenticated,
        by_id::route,
    )
    .fallback_501(),
    EndpointSpec::not_implemented("/{version}/users/{ids}/{*rest}", V),
];
