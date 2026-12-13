//! Password sign-in, session admission and revocation for the dedicated
//! console listener. No error response contains request or store details.

use std::sync::Arc;

use axum::extract::rejection::JsonRejection;
use axum::extract::{Request, State};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use http::header::{RETRY_AFTER, SET_COOKIE};
use http::{HeaderMap, HeaderValue, StatusCode};
use liberty_auth::{LoginError, PasswordError, console_session_tag};
use liberty_core::ClientAddress;
use liberty_manage::{Error, Mode, RequestId, ResolveError, invites};
use liberty_wire::error::codes::ErrorCode;
use serde::Deserialize;

use super::Console;
use crate::extract::cookie;

const COOKIE_NAME: &str = "__Host-liberty-console";
const SESSION: &str = "x-liberty-session";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Login {
    email: String,
    password: String,
    #[serde(rename = "invitationCode")]
    invitation: Option<invites::AcceptCode>,
    #[serde(default, rename = "createAccount")]
    create_account: bool,
}

fn header_error(error: &http::header::InvalidHeaderValue) -> StatusCode {
    tracing::error!(%error,"could not encode console response header");
    StatusCode::INTERNAL_SERVER_ERROR
}

fn set_cookie(value: &str) -> Result<Response, StatusCode> {
    let expiry = if value.is_empty() { "; Max-Age=0" } else { "" };
    let mut header = HeaderValue::try_from(format!(
        "{COOKIE_NAME}={value}; Path=/; Secure; HttpOnly; SameSite=Strict{expiry}"
    ))
    .map_err(|error| header_error(&error))?;
    header.set_sensitive(true);
    Ok((StatusCode::NO_CONTENT, [(SET_COOKIE, header)]).into_response())
}

fn identified(mut response: Response, tag: String) -> Result<Response, StatusCode> {
    let header = HeaderValue::try_from(tag).map_err(|error| header_error(&error))?;
    response.headers_mut().insert(SESSION, header);
    if response.status() == StatusCode::NO_CONTENT {
        response.headers_mut().insert(
            "x-liberty-version",
            HeaderValue::from_static(env!("CARGO_PKG_VERSION")),
        );
    }
    Ok(response)
}

fn status(error: &ResolveError) -> StatusCode {
    match error {
        ResolveError::Unauthenticated => StatusCode::UNAUTHORIZED,
        ResolveError::InsufficientScope => StatusCode::FORBIDDEN,
        ResolveError::Busy
        | ResolveError::Store(_)
        | ResolveError::Clock(_)
        | ResolveError::Memberships(_) => StatusCode::SERVICE_UNAVAILABLE,
    }
}

fn login_failure(error: &LoginError) -> Response {
    match error {
        LoginError::InvalidCredentials => StatusCode::UNAUTHORIZED.into_response(),
        LoginError::Throttled(limit) => (
            ErrorCode::TooManyAuthAttempts.status(),
            [(
                RETRY_AFTER,
                crate::error::retry_after_value(limit.retry_after),
            )],
        )
            .into_response(),
        LoginError::Password(PasswordError::Busy) | LoginError::Access(_) => {
            StatusCode::SERVICE_UNAVAILABLE.into_response()
        }
        LoginError::Password(_) | LoginError::Expiry(_) => {
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

async fn revoke(state: &Console, value: &str) -> Result<(), StatusCode> {
    state
        .auth
        .logout(value)
        .await
        .map_err(|error| crate::ApiError::from(error).status())?;
    Ok(())
}

/// An authenticated account can join its first project before it has Console
/// standing. The only command available in this step is the holder-only
/// HTTP acceptance command, which checks the address, code and inviter.
async fn admit(
    state: &Console,
    client: ClientAddress,
    session: &liberty_auth::IssuedSession,
    invitation: Option<invites::AcceptCode>,
) -> Result<(), StatusCode> {
    let value = session.token.expose();
    if let Some(code) = invitation {
        let caller = state
            .auth
            .resolve(value)
            .await
            .map_err(|error| status(&error))?;
        if code.is_admin() {
            state
                .service
                .accept_admin(&caller, session, &code)
                .await
                .map_err(|error| invitation_failure(&error))?;
        } else {
            let context = caller.into_http_context(RequestId::new(), client.into());
            state
                .service
                .run(&context, invites::Accept { code }, Mode::Apply, None)
                .await
                .map_err(|error| invitation_failure(&error))?;
        }
    }
    // Reload grants after acceptance and apply normal session admission.
    state
        .auth
        .authorize(value, client.into())
        .await
        .map_err(|error| status(&error))?;
    Ok(())
}

fn invitation_failure(error: &Error) -> StatusCode {
    match error {
        Error::NotFound(_) | Error::Conflict(_) | Error::Forbidden { .. } => {
            StatusCode::BAD_REQUEST
        }
        _ => super::commands::failure(error).status(),
    }
}

/// New administrators must explicitly choose registration. Never treat a
/// failed sign-in as permission to create or reset an existing account.
async fn register(
    state: &Console,
    client: ClientAddress,
    input: &mut Login,
) -> Result<(), Response> {
    let Some(code) = input
        .invitation
        .take()
        .filter(invites::AcceptCode::is_admin)
    else {
        return Err(StatusCode::BAD_REQUEST.into_response());
    };
    let minimum = liberty_core::ManagementLimits::MIN_SIGNUP_PASSWORD_CHARS;
    if input.password.chars().count() < minimum {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "error": "password_too_short", "minimum": minimum,
            })),
        )
            .into_response());
    }
    let hash = state
        .auth
        .admin_signup_hash(client.ip(), &input.email, input.password.clone(), &code)
        .await
        .map_err(|error| login_failure(&error))?;
    state
        .service
        .register_admin(&input.email, &code, &hash)
        .await
        .map_err(|error| invitation_failure(&error).into_response())
}

pub(super) async fn login(
    State(state): State<Arc<Console>>,
    Extension(client): Extension<ClientAddress>,
    input: Result<Json<Login>, JsonRejection>,
) -> Result<Response, StatusCode> {
    let Json(mut input) = input.map_err(|err| super::browser::rejected_json(&err))?;
    if input.create_account
        && let Err(response) = register(&state, client, &mut input).await
    {
        return Ok(response);
    }
    let session = match state
        .auth
        .login(client.ip(), &input.email, input.password)
        .await
    {
        Ok(session) => session,
        Err(error) => return Ok(login_failure(&error)),
    };
    let value = session.token.expose();
    if let Err(error) = admit(&state, client, &session, input.invitation).await {
        revoke(&state, value).await?;
        return Err(error);
    }
    identified(set_cookie(value)?, console_session_tag(value))
}

pub(super) async fn logout(
    State(state): State<Arc<Console>>,
    headers: HeaderMap,
) -> Result<Response, StatusCode> {
    if let Some(value) = cookie(&headers, COOKIE_NAME)? {
        revoke(&state, value).await?;
    }
    set_cookie("")
}

pub(super) async fn authorize(
    State(state): State<Arc<Console>>,
    Extension(client): Extension<ClientAddress>,
    mut req: Request,
    next: Next,
) -> Result<Response, StatusCode> {
    let value = cookie(req.headers(), COOKIE_NAME)?.ok_or(StatusCode::UNAUTHORIZED)?;
    let context = state
        .auth
        .authorize(value, client.into())
        .await
        .map_err(|error| status(&error))?;
    let tag = console_session_tag(value);
    req.extensions_mut().insert(context);
    identified(next.run(req).await, tag)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use liberty_auth::Throttled;

    use super::*;

    #[test]
    fn login_limit_never_invites_an_early_retry() {
        let response = login_failure(&LoginError::Throttled(Throttled {
            retry_after: Duration::from_millis(1500),
        }));
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(response.headers()[RETRY_AFTER], "2");
    }
}
