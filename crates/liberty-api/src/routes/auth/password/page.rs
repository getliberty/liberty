//! `GET /v{v}/auth/login/password` (self-contained HTML login form with zero
//! third-party assets and strict CSP), `Sec-Fetch-Site` CSRF check, and
//! form/JSON body decoding for `POST /v{v}/auth/login/password`.
//! Human review: auth.

use std::sync::Arc;

use axum::extract::State;
use axum::response::{IntoResponse, Response};
use http::header::{
    CONTENT_SECURITY_POLICY, CONTENT_TYPE, HeaderName, X_CONTENT_TYPE_OPTIONS, X_FRAME_OPTIONS,
};
use http::{HeaderMap, HeaderValue, StatusCode};
use liberty_core::{ApiVersion as CoreApiVersion, ProjectId};
use liberty_wire::control::auth::LoginQuery;
use liberty_wire::control::login::PasswordLoginForm;

use super::handler::PASSWORD_LOGIN_PATH;
use crate::error::{ApiError, NotFoundKind};
use crate::extract::{ApiVersion, Host, QueryParams};
use crate::push_escaped_html;
use crate::routes::auth::login::{bad_request, private};
use crate::routes::auth::redirect::{LoginHost, query_redirect};
use crate::state::AppState;

const X_CONTENT_TYPE_NOSNIFF: &str = "nosniff";
const X_FRAME_DENY: &str = "DENY";
const HTML_CONTENT_TYPE: &str = "text/html; charset=utf-8";

/// Decoded `POST /auth/login/password` form submission.
pub(super) struct Submission {
    pub(super) form: PasswordLoginForm,
    pub(super) with_sid: Option<String>,
}

/// Builds the strict CSP header allowing `form-action` to follow the post-login
/// `303 See Other` redirect to the validated target `origin` (Chrome, Safari,
/// and Playwright enforce `form-action` on redirect targets).
fn build_login_csp(origin: &str) -> Result<HeaderValue, ApiError> {
    let policy = format!(
        "default-src 'none'; style-src 'unsafe-inline'; form-action 'self' {origin}; frame-ancestors 'none'; base-uri 'none'"
    );
    HeaderValue::try_from(policy)
        .map_err(|error| ApiError::internal(format!("login CSP header: {error}")))
}

pub(super) async fn page(
    ApiVersion(version): ApiVersion,
    State(state): State<Arc<AppState>>,
    Host(target): Host,
    QueryParams(query): QueryParams<LoginQuery>,
) -> Response {
    private(render_checked(&state, version, target.project(), &query).await)
}

async fn render_checked(
    state: &AppState,
    version: CoreApiVersion,
    host_project: Option<&ProjectId>,
    query: &LoginQuery,
) -> Result<Response, ApiError> {
    if state.password_login.is_none() {
        return Err(ApiError::NotFound(NotFoundKind::PasswordLogin));
    }
    let redirect = query_redirect(state, LoginHost::of(host_project), query)
        .await?
        .redirect;
    let csp = build_login_csp(redirect.origin())?;
    let action = PASSWORD_LOGIN_PATH.replacen("{version}", &version.to_string(), 1);
    let html = render_html(
        &action,
        query,
        redirect.origin(),
        host_project.map(ProjectId::as_str),
    );
    let headers: [(HeaderName, HeaderValue); 4] = [
        (CONTENT_TYPE, HeaderValue::from_static(HTML_CONTENT_TYPE)),
        (CONTENT_SECURITY_POLICY, csp),
        (
            X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static(X_CONTENT_TYPE_NOSNIFF),
        ),
        (X_FRAME_OPTIONS, HeaderValue::from_static(X_FRAME_DENY)),
    ];
    Ok((StatusCode::OK, headers, html).into_response())
}

fn render_hidden_inputs(query: &LoginQuery) -> String {
    let mut hidden = String::new();
    for (name, value) in [
        ("origin", query.origin.as_deref()),
        ("projectId", query.project_id.as_deref()),
        ("type", query.login_type.as_deref()),
        ("withSid", query.with_sid.as_deref()),
    ] {
        if let Some(val) = value {
            hidden.push_str(r#"<input type="hidden" name=""#);
            hidden.push_str(name);
            hidden.push_str(r#"" value=""#);
            push_escaped_html(&mut hidden, val);
            hidden.push_str(r#"">"#);
        }
    }
    hidden
}

fn render_html(
    action: &str,
    query: &LoginQuery,
    target_origin: &str,
    host_project: Option<&str>,
) -> String {
    let hidden = render_hidden_inputs(query);
    let escaped_action = escape_html(action);
    let escaped_origin = escape_html(target_origin);
    let context = match host_project {
        Some(project) => {
            let escaped_project = escape_html(project);
            format!(
                "<p class=\"context\">Continue to <code>{escaped_origin}</code> for project <code>{escaped_project}</code>.</p>"
            )
        }
        None => format!("<p class=\"context\">Continue to <code>{escaped_origin}</code>.</p>"),
    };
    format!(
        r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Sign in — Liberty</title>
<style>
body{{font-family:system-ui,-apple-system,sans-serif;background:#f5f5f5;color:#111;margin:0;display:grid;place-items:center;min-height:100vh}}
main{{background:#fff;padding:2rem;border-radius:8px;box-shadow:0 1px 4px rgba(0,0,0,.1);width:100%;max-width:22rem}}
h1{{margin:0 0 .5rem;font-size:1.25rem}}
.context{{margin:0 0 1.25rem;font-size:.875rem;color:#444;word-break:break-all}}
code{{font-family:ui-monospace,monospace;font-size:.85em}}
label{{display:block;font-size:.875rem;margin-bottom:.25rem}}
input[type=email],input[type=password]{{width:100%;box-sizing:border-box;padding:.5rem .625rem;margin-bottom:1rem;border:1px solid #ccc;border-radius:4px;font:inherit}}
button{{width:100%;padding:.625rem;border:0;border-radius:4px;background:#111;color:#fff;font:inherit;cursor:pointer}}
</style>
</head>
<body>
<main>
<h1>Sign in</h1>
{context}
<form method="post" action="{escaped_action}">
{hidden}
<label for="email">Email</label>
<input id="email" name="email" type="email" required autocomplete="username">
<label for="password">Password</label>
<input id="password" name="password" type="password" required autocomplete="current-password">
<button type="submit">Sign in</button>
</form>
</main>
</body>
</html>
"#
    )
}

/// Rejects cross-site browser form submissions when `Sec-Fetch-Site` is sent
/// (allowing `same-origin` and `none`, and allowing non-browser clients that
/// omit the header).
pub(super) fn check_sec_fetch_site(headers: &HeaderMap) -> Result<(), ApiError> {
    let Some(value) = headers.get("sec-fetch-site") else {
        return Ok(());
    };
    let raw = value
        .to_str()
        .map_err(|error| bad_request(format!("invalid Sec-Fetch-Site header: {error}")))?;
    if matches!(raw, "same-origin" | "none") {
        Ok(())
    } else {
        Err(bad_request(format!(
            "cross-site login submission rejected (Sec-Fetch-Site: {raw})"
        )))
    }
}

/// Parses a `POST /auth/login/password` body (`application/x-www-form-urlencoded`
/// or `application/json`), falling back to `query` for omitted redirect fields.
pub(super) fn parse_submission(
    headers: &HeaderMap,
    body: &[u8],
    query: &LoginQuery,
) -> Result<Submission, ApiError> {
    let content_type = match headers.get(CONTENT_TYPE) {
        None => None,
        Some(value) => {
            let raw = value
                .to_str()
                .map_err(|error| bad_request(format!("invalid Content-Type header: {error}")))?;
            let media_type = raw
                .split(';')
                .next()
                .map_or("", str::trim)
                .to_ascii_lowercase();
            Some(media_type)
        }
    };
    let (mut form, mut with_sid) = match content_type.as_deref() {
        Some("application/json") => {
            let parsed: PasswordLoginForm = serde_json::from_slice(body)
                .map_err(|error| bad_request(format!("invalid login JSON body: {error}")))?;
            (parsed, None)
        }
        Some("application/x-www-form-urlencoded") | None => parse_urlencoded(body)?,
        Some(other) => {
            return Err(bad_request(format!(
                "unsupported Content-Type {other:?}; expected application/x-www-form-urlencoded or application/json"
            )));
        }
    };
    if form.origin.is_none() {
        form.origin.clone_from(&query.origin);
    }
    if form.project_id.is_none() {
        form.project_id.clone_from(&query.project_id);
    }
    if form.login_type.is_none() {
        form.login_type.clone_from(&query.login_type);
    }
    if with_sid.is_none() {
        with_sid.clone_from(&query.with_sid);
    }
    Ok(Submission { form, with_sid })
}

fn parse_urlencoded(body: &[u8]) -> Result<(PasswordLoginForm, Option<String>), ApiError> {
    let mut email = None;
    let mut password = None;
    let mut origin = None;
    let mut project_id = None;
    let mut login_type = None;
    let mut with_sid = None;
    for (key, value) in form_urlencoded::parse(body) {
        match key.as_ref() {
            "email" => email = Some(value.into_owned()),
            "password" => password = Some(value.into_owned()),
            "origin" => origin = Some(value.into_owned()),
            "projectId" => project_id = Some(value.into_owned()),
            "type" => login_type = Some(value.into_owned()),
            "withSid" => with_sid = Some(value.into_owned()),
            _ => {}
        }
    }
    let email = email.ok_or_else(|| bad_request("`email` is required".to_owned()))?;
    let password = password.ok_or_else(|| bad_request("`password` is required".to_owned()))?;
    Ok((
        PasswordLoginForm {
            email,
            password,
            origin,
            project_id,
            login_type,
        },
        with_sid,
    ))
}

/// Escapes HTML special characters for attribute and text contexts.
fn escape_html(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    push_escaped_html(&mut out, raw);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_escaping_neutralizes_attribute_breakouts() {
        assert_eq!(
            escape_html(r#"http://localhost:3333/"><script>alert('x')&</script>"#),
            "http://localhost:3333/&quot;&gt;&lt;script&gt;alert(&#39;x&#39;)&amp;&lt;/script&gt;"
        );
    }

    #[test]
    fn rendered_page_has_no_external_urls_and_posts_to_same_host() {
        let html = render_html(
            "/v2026-11-24/auth/login/password",
            &LoginQuery {
                origin: Some("http://localhost:3333".to_owned()),
                project_id: Some("p1".to_owned()),
                login_type: Some("dual".to_owned()),
                with_sid: None,
            },
            "http://localhost:3333",
            Some("p1"),
        );
        assert!(html.contains(r#"action="/v2026-11-24/auth/login/password""#));
        assert!(html.contains("<code>http://localhost:3333</code>"));
        assert!(html.contains("<code>p1</code>"));
        assert!(!html.contains("<script"));
        assert!(!html.contains("<link"));
        assert!(!html.contains("<img"));
        assert!(!html.contains("src="));
    }
}
