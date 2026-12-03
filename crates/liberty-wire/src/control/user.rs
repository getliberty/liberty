//! `CurrentUser` (`GET /users/me`) and `User` (`GET /users/{ids}`).

use serde::{Deserialize, Serialize};

/// The signed-in user (`GET /users/me`). Studio treats the request as
/// logged in only when `id` is a string.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CurrentUser {
    /// The user id.
    pub id: String,
    /// Global user id required by Studio v7 Comments v2 (`currentUser.sanityUserId`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sanity_user_id: Option<String>,
    /// The display name.
    pub name: String,
    /// The e-mail address.
    pub email: String,
    /// Avatar URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_image: Option<String>,
    /// The login provider.
    pub provider: String,
    /// The project role name.
    pub role: String,
    /// The project roles.
    pub roles: Vec<RoleRef>,
}

/// A role as `roles[]` and `members[].roles[]` carry it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleRef {
    /// The role name (`administrator`).
    pub name: String,
    /// The role title (`Administrator`).
    pub title: String,
}

/// A user as other users see them (avatars, history authors).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct User {
    /// The user id.
    pub id: String,
    /// Global user id used by Studio v7 Comments v2.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sanity_user_id: Option<String>,
    /// The display name.
    pub display_name: String,
    /// Avatar URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_url: Option<String>,
    /// The e-mail address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
}

/// `GET /users/{ids}`: one user for one requested id, else an array.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum UsersResponse {
    /// One id was requested and is known.
    One(User),
    /// Several ids were requested (or one unknown id): the known ones.
    Many(Vec<User>),
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn current_user_uses_camel_case_and_omits_missing_image() {
        let user = CurrentUser {
            id: "u1".into(),
            sanity_user_id: Some("u1".into()),
            name: "Dev".into(),
            email: "dev@example.test".into(),
            profile_image: None,
            provider: "liberty-dev".into(),
            role: "administrator".into(),
            roles: vec![RoleRef {
                name: "administrator".into(),
                title: "Administrator".into(),
            }],
        };
        let value = json!({"id": "u1", "sanityUserId": "u1", "name": "Dev", "email": "dev@example.test",
            "provider": "liberty-dev", "role": "administrator",
            "roles": [{"name": "administrator", "title": "Administrator"}]});
        assert_eq!(serde_json::to_value(&user).unwrap(), value);
        assert_eq!(serde_json::from_value::<CurrentUser>(value).unwrap(), user);
    }

    #[test]
    fn users_response_is_an_object_or_an_array() {
        let user = User {
            id: "u1".into(),
            sanity_user_id: Some("u1".into()),
            display_name: "Dev".into(),
            image_url: None,
            email: None,
        };
        assert_eq!(
            serde_json::to_value(UsersResponse::One(user.clone())).unwrap(),
            json!({"id": "u1", "sanityUserId": "u1", "displayName": "Dev"})
        );
        assert_eq!(
            serde_json::to_value(UsersResponse::Many(vec![user])).unwrap(),
            json!([{"id": "u1", "sanityUserId": "u1", "displayName": "Dev"}])
        );
    }
}
