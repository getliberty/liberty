//! The request builders and setup steps the probe groups share.

use serde_json::{Map, Value, json};

use crate::oracle::probe::{Host, Http, RequestBody, Step};

/// The API versions that decide behaviour: the client's default, the first
/// dated one, the first with releases and version actions, and experimental.
pub(super) const VERSIONS: [&str; 4] = ["v1", "v2021-03-25", "v2025-02-19", "vX"];

/// The first API version with release and version actions.
pub(super) const ACTIONS_VERSION: &str = "v2025-02-19";

/// The API version of asset uploads (the client's).
pub(super) const ASSETS_VERSION: &str = "v2021-06-07";

/// The first API version with variant actions.
pub(super) const VARIANTS_VERSION: &str = "v2025-08-18";

/// `POST /<version>/data/mutate/<dataset>` with the client's usual
/// `returnIds=true&visibility=sync`.
pub(super) fn mutate(version: &str, body: impl Into<RequestBody>) -> Http {
    Http::post(
        Host::Project,
        &format!("/{version}/data/mutate/<dataset>"),
        body,
    )
    .query("returnIds", "true")
    .query("visibility", "sync")
}

/// `POST /<version>/data/actions/<dataset>` with `actions` in the body.
pub(super) fn actions(version: &str, actions: Value) -> Http {
    actions_body(
        version,
        Value::Object(Map::from_iter([("actions".to_owned(), actions)])),
    )
}

/// `POST /<version>/data/actions/<dataset>` with a whole body (options too).
pub(super) fn actions_body(version: &str, body: Value) -> Http {
    Http::post(
        Host::Project,
        &format!("/{version}/data/actions/<dataset>"),
        body,
    )
}

/// `GET /<version>/data/doc/<dataset>/<id>`.
pub(super) fn doc(version: &str, id: &str) -> Http {
    Http::get(
        Host::Project,
        &format!("/{version}/data/doc/<dataset>/{id}"),
    )
}

/// A setup step that creates the published document `id` of type `post`.
pub(super) fn create_post(id: &str) -> Step {
    mutate(
        ACTIONS_VERSION,
        json!({"mutations": [{"create": {"_id": id, "_type": "post", "title": id}}]}),
    )
    .note(format!("setup: published {id}"))
    .setup()
}

/// A setup step that creates the release `id` (`releaseType: asap`).
pub(super) fn create_release(id: &str) -> Step {
    actions(
        ACTIONS_VERSION,
        json!([{
            "actionType": "sanity.action.release.create",
            "releaseId": id,
            "metadata": {"title": id, "releaseType": "asap"},
        }]),
    )
    .note(format!("setup: release {id}"))
    .setup()
}
