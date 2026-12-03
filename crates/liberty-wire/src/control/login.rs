//! Password login form DTO.

use std::fmt;

use serde::{Deserialize, Serialize};

/// Form body submitted to the password login endpoint (`POST /auth/login/password`).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PasswordLoginForm {
    /// Account e-mail address.
    pub email: String,
    /// Plaintext password submitted by the user (redacted in `Debug`).
    pub password: String,
    /// Return origin (`<origin>#sid=<sid>` or CLI loopback callback).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    /// Optional target project id from the Studio login flow.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    /// Login redirect mode (`dual`, `cookie` or `token`).
    #[serde(default, rename = "type", skip_serializing_if = "Option::is_none")]
    pub login_type: Option<String>,
}

/// Never prints the plaintext password.
impl fmt::Debug for PasswordLoginForm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PasswordLoginForm")
            .field("email", &self.email)
            .field("password", &liberty_core::REDACTED)
            .field("origin", &self.origin)
            .field("project_id", &self.project_id)
            .field("login_type", &self.login_type)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::PasswordLoginForm;

    #[test]
    fn password_login_form_redacts_password_and_round_trips() {
        let form = PasswordLoginForm {
            email: "alice@example.test".to_owned(),
            password: "super-secret-password".to_owned(),
            origin: Some("http://localhost:3333".to_owned()),
            project_id: Some("proj1".to_owned()),
            login_type: Some("dual".to_owned()),
        };
        let shown = format!("{form:?}");
        assert!(shown.contains("<redacted>"));
        assert!(!shown.contains("super-secret-password"));

        let value = serde_json::to_value(&form).unwrap();
        assert_eq!(
            value,
            json!({
                "email": "alice@example.test",
                "password": "super-secret-password",
                "origin": "http://localhost:3333",
                "projectId": "proj1",
                "type": "dual"
            })
        );
        let decoded: PasswordLoginForm = serde_json::from_value(value).unwrap();
        assert_eq!(decoded, form);

        let minimal: PasswordLoginForm = serde_json::from_value(json!({
            "email": "bob@example.test",
            "password": "pw"
        }))
        .unwrap();
        assert_eq!(minimal.origin, None);
        assert_eq!(minimal.project_id, None);
        assert_eq!(minimal.login_type, None);
        assert_eq!(
            serde_json::to_value(&minimal).unwrap(),
            json!({"email": "bob@example.test", "password": "pw"})
        );
    }
}
