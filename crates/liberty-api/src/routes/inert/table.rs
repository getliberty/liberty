//! Inert endpoints: paths Studio or `@sanity/client` call whose answer is a
//! fixed, harmless body (empty lists, disabled features, "not here"). One row
//! per path, each citing the inventory entry, Studio flow or client source
//! it comes from. Every row is answered by `handler` for its one method (every
//! method, for a resource type hosted nowhere here); other methods get the
//! shared 501.

use super::handler;
use crate::error::NotFoundKind;
use crate::framework::{AuthNeed, EndpointSpec, Scope};

/// A fixed answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Answer {
    /// 200 with this JSON body.
    Json(&'static str),
    /// 204.
    NoContent,
    /// Sanity-shaped 404: the feature does not exist here.
    NotFound,
    /// Sanity-shaped 404 naming the missing resource: a resource type
    /// Liberty hosts none of, so every id is missing.
    Missing(NotFoundKind),
}

/// The one method an inert row answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Verb {
    /// `GET` (reads).
    Get,
    /// `POST` (telemetry and feedback sinks).
    Post,
    /// Every method (a resource that is not here, whatever is asked of it).
    Any,
}

impl Verb {
    /// Whether `method` is this verb.
    pub(crate) fn is(self, method: &http::Method) -> bool {
        match self {
            Self::Get => method == http::Method::GET,
            Self::Post => method == http::Method::POST,
            Self::Any => true,
        }
    }
}

/// One inert path and its answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct InertRow {
    /// The axum route.
    pub path: &'static str,
    /// The method it answers.
    pub verb: Verb,
    /// What it answers.
    pub answer: Answer,
}

const fn get(path: &'static str, answer: Answer) -> InertRow {
    InertRow {
        path,
        verb: Verb::Get,
        answer,
    }
}

const fn missing(path: &'static str, kind: NotFoundKind) -> InertRow {
    InertRow {
        path,
        verb: Verb::Any,
        answer: Answer::Missing(kind),
    }
}

const fn post(path: &'static str, answer: Answer) -> InertRow {
    InertRow {
        path,
        verb: Verb::Post,
        answer,
    }
}

/// Every inert path.
pub(crate) const ROWS: &[InertRow] = &[
    // INV#34: telemetry consent; `denied` stops all batches.
    get(
        "/{version}/intake/telemetry-status",
        Answer::Json(r#"{"status":"denied"}"#),
    ),
    post("/{version}/intake/batch", Answer::NoContent),
    // Inventory "Hard-coded sanity hosts": Sentry and feedback tunnels.
    post("/{version}/intake/tracing", Answer::NoContent),
    post("/{version}/intake/feedback", Answer::NoContent),
    // INV#35: announcements, free trial, help.
    get("/{version}/journey/announcements", Answer::Json("[]")),
    get("/{version}/journey/trial", Answer::Json("null")),
    // Studio 7 useUpsellData: this instance has no hosted upgrade offers.
    get("/{version}/journey/content-releases", Answer::Json("null")),
    get("/{version}/journey/scheduled-drafts", Answer::Json("null")),
    get("/{version}/journey/tasks", Answer::Json("null")),
    get("/{version}/journey/comments", Answer::Json("null")),
    get("/{version}/help", Answer::Json("{}")),
    // Studio 7 useStudioAppIdStore maps the data array to hosted Studio URLs.
    get(
        "/{version}/projects/{project}/applications",
        Answer::Json(r#"{"data":[]}"#),
    ),
    // INV#33: deployed applications and the live manifest.
    get(
        "/{version}/projects/{project}/user-applications",
        Answer::Json("[]"),
    ),
    get(
        "/{version}/projects/{project}/user-applications/{application}/config/live-manifest",
        Answer::NotFound,
    ),
    // INV#27: release limits.
    get(
        "/{version}/projects/{project}/new-content-release-allowed",
        Answer::Json("{}"),
    ),
    // INV#35: subscriptions and geo lookups.
    get(
        "/{version}/subscriptions/project/{project}",
        Answer::Json("{}"),
    ),
    get("/{version}/geoip/country", Answer::Json("{}")),
    // INV#31: scheduled publishing.
    get(
        "/{version}/schedules/{*rest}",
        Answer::Json(r#"{"schedules":[]}"#),
    ),
    // INV#16: search field depth; 404 means the default.
    get(
        "/{version}/projects/{project}/datasets/{dataset}/settings/indexing",
        Answer::NotFound,
    ),
    // M1 plan R4: no embeddings index.
    get(
        "/{version}/projects/{project}/datasets/{dataset}/embeddings-index/settings",
        Answer::Json(r#"{"enabled":false}"#),
    ),
    // INV#15: schema descriptors (skipped without the deployStudio grant).
    get("/{version}/descriptors/{*rest}", Answer::NotFound),
    // The `@sanity/client` resources other than a dataset
    // (`resourceDataBase` in its `data/dataMethods.ts`, including
    // Studio's Media Library): none is hosted here.
    missing(
        "/{version}/media-libraries/{*rest}",
        NotFoundKind::MediaLibrary,
    ),
    missing("/{version}/canvases/{*rest}", NotFoundKind::Canvas),
    missing("/{version}/dashboards/{*rest}", NotFoundKind::Dashboard),
    missing(
        "/{version}/knowledge-bases/{*rest}",
        NotFoundKind::KnowledgeBase,
    ),
    // INV#35: agent bundles and AI assist.
    get("/{version}/agent/{*rest}", Answer::NotFound),
    get("/{version}/assist/{*rest}", Answer::NotFound),
];

/// The inert endpoint family: one spec per row, all answered by `handler`.
pub(crate) const ENDPOINTS: &[EndpointSpec] = &SPECS;

const SPECS: [EndpointSpec; ROWS.len()] = {
    let mut specs =
        [EndpointSpec::route("", Scope::Versioned, AuthNeed::Public, handler::route); ROWS.len()];
    let mut i = 0;
    while i < ROWS.len() {
        specs[i].path = ROWS[i].path;
        i += 1;
    }
    specs
};
