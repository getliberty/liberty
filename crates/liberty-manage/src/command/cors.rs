//! CORS origins (`cors.*`; task MX3): the inputs and the listing here, the
//! changes in one file each (`add`, `delete`). Every origin is parsed and
//! normalised by the one origin model ([`crate::cors::CorsOrigin`]) before
//! it is stored; `*` never allows credentials. Each change bumps the
//! project's `cors_generation`, which the API's origin cache revalidates
//! against. Audit rows hold the origin's id, its normalised text and its
//! credentials flag only. Human review: CORS is a security boundary.

mod add;
mod delete;

use liberty_core::{CorsOriginId, ProjectId};
use liberty_store::{CorsOriginRow, ManageCatalog};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::audit::Fields;
use crate::cors::CorsOrigin;
use crate::service::{Call, ManageTx, ReadCommand};

/// `cors.list`: the origins of a project, oldest first.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct List {
    /// The project.
    pub project: ProjectId,
}

/// `cors.add`: allow an origin. It is normalised as the Sanity CLI
/// normalises it (`https://Example.com:443/` is stored as
/// `https://example.com`); a project lists each origin once.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Add {
    /// The project.
    pub project: ProjectId,
    /// `scheme://host[:port]`, whose host may hold `*` (one label, or part
    /// of one) and whose port may be `*`; or `*`, `null`, `file:///*`.
    #[schemars(with = "CorsOrigin")]
    pub origin: String,
    /// Whether pages on the origin may send the visitor's token or session.
    /// Defaults to `false`, as the Sanity CLI's unattended `cors add`; `*`
    /// never may.
    #[serde(default)]
    pub allow_credentials: bool,
}

/// `cors.delete`: remove an origin, by the id `cors.list` answers.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Delete {
    /// The project.
    pub project: ProjectId,
    /// The origin's id.
    pub id: CorsOriginId,
}

/// An allowed origin of a project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Origin {
    /// Its id (a number, as Sanity's).
    pub id: CorsOriginId,
    /// The normalised origin.
    pub origin: String,
    /// Whether pages on it may send credentials.
    pub allow_credentials: bool,
    /// The project it belongs to.
    pub project: ProjectId,
    /// When it was added, in UTC.
    #[schemars(extend("format" = "date-time"))]
    pub created_at: String,
}

impl Origin {
    fn of(project: &ProjectId, row: CorsOriginRow) -> Self {
        Self {
            id: row.id,
            origin: row.origin,
            allow_credentials: row.allow_credentials,
            project: project.clone(),
            created_at: row.created_at.event_text(),
        }
    }
}

/// The audit fields of an origin's id.
fn identified(id: CorsOriginId) -> Fields {
    Fields::new().with("id", &id)
}

impl ReadCommand for List {
    async fn read(self, call: &Call<'_>, tx: &mut ManageTx) -> crate::Result<Self::Output> {
        let rows = ManageCatalog::cors_origins(tx.conn(), call.scope(), &self.project).await?;
        Ok(rows
            .into_iter()
            .map(|row| Origin::of(&self.project, row))
            .collect())
    }
}
