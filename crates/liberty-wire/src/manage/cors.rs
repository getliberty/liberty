//! CORS origins as the Sanity CLI sends and reads them (`@sanity/cli` `services/cors.ts`, API `v2025-08-14`, global host):
//! `cors add` posts an [`AddOriginRequest`] and logs the [`CorsOrigin`]
//! answer; `cors list` reads [`CorsOrigin`]s and prints `origin`; `cors
//! delete` finds the id by `origin` and reads [`DeletedOrigin`].
//! `sanity init` reads the created origin's `id`.

use serde::{Deserialize, Serialize};

/// `POST /projects/<p>/cors`: the origin, normalised by the CLI already.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddOriginRequest {
    /// The origin.
    pub origin: String,
    /// Whether the origin may send credentials. The CLI always sends it;
    /// absent means `false`. unverified: settle with fixture
    /// `mgmt-cors-create-answer`.
    #[serde(default)]
    pub allow_credentials: bool,
}

/// One origin of `GET /projects/<p>/cors`, and the `201` body of a created
/// one (`CorsOrigin` in the CLI's `services/cors.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CorsOrigin {
    /// Its id: a number.
    pub id: i64,
    /// The normalised origin.
    pub origin: String,
    /// Whether it may send credentials.
    pub allow_credentials: bool,
    /// The project.
    pub project_id: String,
    /// When it was added, RFC 3339 in UTC.
    pub created_at: String,
    /// Origins are never edited, so always `null`. unverified: settle with
    /// fixture `mgmt-cors-create-answer`.
    pub updated_at: Option<String>,
    /// A listed origin is live, so always `null`.
    pub deleted_at: Option<String>,
}

/// The `200` body of `DELETE /projects/<p>/cors/<id>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeletedOrigin {
    /// The deleted origin's id.
    pub id: i64,
    /// Always `true`.
    pub deleted: bool,
}
