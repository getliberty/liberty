//! Auth provider, token and CORS-check shapes.

use serde::{Deserialize, Serialize};

/// `GET /auth/providers`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProvidersResponse {
    /// The login providers; Studio shows one button each.
    pub providers: Vec<AuthProvider>,
}

/// One login provider. Studio navigates to
/// `<url>?origin=<studio url>&projectId=<id>&type=dual`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthProvider {
    /// The provider id.
    pub name: String,
    /// The button text.
    pub title: String,
    /// The absolute login URL.
    pub url: String,
}

/// The query of `GET /auth/login/<provider>`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoginQuery {
    /// Where to send the browser back to (`<origin><path>`).
    #[serde(default)]
    pub origin: Option<String>,
    /// The project the Studio logs in to; informational.
    #[serde(default)]
    pub project_id: Option<String>,
    /// `dual`, `cookie` or `token`; the sid always goes in the fragment.
    #[serde(default, rename = "type")]
    pub login_type: Option<String>,
    /// `true` for `type=token` Studios; the sid always goes in the fragment.
    #[serde(default)]
    pub with_sid: Option<String>,
}

/// The query of `GET /auth/fetch`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FetchQuery {
    /// The one-time session id from the login redirect.
    #[serde(default)]
    pub sid: Option<String>,
    /// The request tag; ignored.
    #[serde(default)]
    pub tag: Option<String>,
}

/// `GET /auth/fetch?sid=`: the token the sid was issued for.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenResponse {
    /// The API token.
    pub token: String,
}

/// Never prints the token.
impl std::fmt::Debug for TokenResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        liberty_core::fmt_redacted("TokenResponse", f)
    }
}

/// `GET /auth/id` for a valid Bearer credential, 401 otherwise. `id` is the caller's `sanityUserId` (what `/users/me`
/// gives), and there is no `expiry` (OQ-31, fixture `auth`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthIdResponse {
    /// The caller's `sanityUserId`.
    pub id: String,
}

/// `GET /check/cors`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CorsCheckResponse {
    /// The verdict for the request's `Origin`.
    pub result: CorsCheckResult,
}

/// Whether the request's `Origin` may call the project, with credentials.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CorsCheckResult {
    /// The origin may call the API.
    pub allowed: bool,
    /// The origin may send credentials.
    pub with_credentials: bool,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn shapes_match_studio() {
        assert_eq!(
            serde_json::to_value(CorsCheckResponse {
                result: CorsCheckResult {
                    allowed: true,
                    with_credentials: true
                }
            })
            .unwrap(),
            json!({"result": {"allowed": true, "withCredentials": true}})
        );
        let query: LoginQuery =
            serde_json::from_value(json!({"origin": "http://x", "type": "dual"})).unwrap();
        assert_eq!(query.login_type.as_deref(), Some("dual"));
        let token = TokenResponse {
            token: "secret".into(),
        };
        assert!(!format!("{token:?}").contains("secret"));
    }
}
