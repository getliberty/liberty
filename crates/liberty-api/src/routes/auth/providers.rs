//! `GET /v{v}/auth/providers`: the
//! login buttons Studio and the Sanity CLI show (password login when enabled,
//! and the dev login when enabled).

use std::sync::Arc;

use axum::Json;
use axum::extract::{Request, State};
use axum::routing::{MethodRouter, get};
use liberty_wire::control::auth::{AuthProvider, ProvidersResponse};

use super::login::{DEV_LOGIN_PATH, DEV_PROVIDER};
use super::password::{PASSWORD_LOGIN_PATH, PASSWORD_PROVIDER};
use crate::error::{ApiError, RequiredExtension};
use crate::extract::ApiVersion;
use crate::framework::{Scope, or_not_implemented};
use crate::host::request_host;
use crate::serve::transport::ConnectionScheme;
use crate::state::AppState;

pub(super) fn route() -> MethodRouter<Arc<AppState>> {
    or_not_implemented(get(providers), Scope::Versioned)
}

async fn providers(
    ApiVersion(version): ApiVersion,
    State(state): State<Arc<AppState>>,
    request: Request,
) -> Result<Json<ProvidersResponse>, ApiError> {
    let mut providers = Vec::new();
    if state.password_login.is_none() && state.dev_login.is_none() {
        return Ok(Json(ProvidersResponse { providers }));
    }
    // The host middleware accepted this host (`Host`, or `:authority`
    // over HTTP/2). The connection service resolves the public scheme.
    let host = request_host(request.headers(), request.uri())?;
    let ConnectionScheme(scheme) = request
        .extensions()
        .get::<ConnectionScheme>()
        .ok_or_else(|| ApiError::missing_layer("GET /providers", RequiredExtension::Connection))?;
    let version_text = version.to_string();
    if state.password_login.is_some() {
        let path = PASSWORD_LOGIN_PATH.replacen("{version}", &version_text, 1);
        providers.push(AuthProvider {
            name: PASSWORD_PROVIDER.to_owned(),
            title: "Email and password".to_owned(),
            url: format!("{scheme}://{host}{path}"),
        });
    }
    if let Some(provider) = super::oidc::advertised(&state, &request) {
        providers.push(provider);
    }
    if state.dev_login.is_some() {
        let path = DEV_LOGIN_PATH.replacen("{version}", &version_text, 1);
        providers.push(AuthProvider {
            name: DEV_PROVIDER.to_owned(),
            title: "Liberty dev login".to_owned(),
            url: format!("{scheme}://{host}{path}"),
        });
    }
    Ok(Json(ProvidersResponse { providers }))
}
