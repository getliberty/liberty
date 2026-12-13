//! `/v{version}/auth/{…}` and `/check/cors`: login providers, the dev
//! login, sessions, logout and the CORS check. Other auth paths (OAuth,
//! M5) keep the catch-all 501 row.

use super::{login, oidc, password, providers, session};
use crate::framework::{AuthNeed, EndpointSpec, Scope};

const V: Scope = Scope::Versioned;
const P: AuthNeed = AuthNeed::Public;

/// The auth endpoint family.
pub(crate) const ENDPOINTS: &[EndpointSpec] = &[
    EndpointSpec::route(
        "/{version}/auth/id",
        V,
        AuthNeed::SignedIn,
        session::id_route,
    )
    .fallback_501(),
    EndpointSpec::route("/{version}/auth/providers", V, P, providers::route),
    EndpointSpec::route("/{version}/auth/fetch", V, P, login::fetch_route),
    EndpointSpec::route("/{version}/auth/logout", V, P, session::logout_route),
    EndpointSpec::route(oidc::START_PATH, V, P, oidc::start_route),
    EndpointSpec::route(oidc::CALLBACK_PATH, V, P, oidc::callback_route),
    EndpointSpec::route(password::PASSWORD_LOGIN_PATH, V, P, password::route),
    EndpointSpec::route(
        login::DEV_LOGIN_PATH,
        V,
        P,
        login::login_without_secret_route,
    ),
    EndpointSpec::route(login::DEV_LOGIN_SECRET_PATH, V, P, login::login_route),
    EndpointSpec::not_implemented("/{version}/auth/{*rest}", V),
    EndpointSpec::route(
        "/{version}/check/cors",
        V,
        P,
        session::check_cors_versioned_route,
    ),
    EndpointSpec::route("/check/cors", Scope::Unscoped, P, session::check_cors_route),
];
