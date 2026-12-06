//! Documents by id (`/data/doc`): one statement that resolves the dataset
//! (current ACL mode, never cached) and reads the requested rows; bodies
//! pass through as stored JSON text, never parsed into a tree.
//!
//! Complexity: one round trip; the rows come from the primary key and
//! `documents_base` indexes (`O(k log n)` for `k` returned rows); the
//! assembly is `O(r + k log k)` for `r` requested ids (hash lookups, plus
//! sorting the extra variants of `includeAllVersions`).

use std::collections::{HashMap, HashSet};

use liberty_core::{AclMode, DatasetScope, DocumentId, DocumentVariant};

use super::{DocumentBody, ReadAccess, RequestedId};
use crate::catalog::decode;
use crate::error::StoreError;
use crate::pool::{Statement, TrackedPool};

/// Which documents to fetch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchRequest {
    /// The ids, in response order (duplicates collapse).
    pub ids: Vec<RequestedId>,
    /// Also return every draft and version of each requested published id.
    pub include_all_versions: bool,
}

/// One entry of a fetch result, in request order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fetched {
    /// The stored document.
    Found {
        /// Its id.
        id: DocumentId,
        /// Its body, exactly as stored.
        body: DocumentBody,
    },
    /// The document is not returned.
    Omitted {
        /// The requested id, as given.
        id: String,
        /// Why.
        reason: OmitReason,
    },
}

/// Why a requested document is not returned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OmitReason {
    /// It does not exist.
    Existence,
    /// The caller may not read it.
    Permission,
}

/// Fetches `request` from the dataset `scope` names, under the access
/// `access_for` derives from the dataset's current ACL mode (read in the
/// same statement, so the decision and the rows share one snapshot).
///
/// Order: each requested id once, in request order; with
/// `include_all_versions`, the other stored variants of a requested
/// published id follow it, by id. A requested id the caller may not read
/// is `Permission` whether or not it exists; an unrequested variant the
/// caller may not read is left out (its existence is not revealed).
pub(crate) async fn fetch(
    pool: &TrackedPool,
    scope: &DatasetScope,
    request: &FetchRequest,
    access_for: impl FnOnce(AclMode) -> ReadAccess,
) -> Result<Vec<Fetched>, StoreError> {
    let requested = Requested::new(request);
    // Only document ids are looked up: no row can have another id.
    let texts: Vec<&str> = requested
        .ids
        .iter()
        .filter(|(id, _)| matches!(id, RequestedId::Document(_)))
        .map(|(_, text)| text.as_str())
        .collect();
    let mut conn = pool.acquire().await?;
    let rows = pool
        .statements()
        .observe_with_rows(
            Statement::FetchDocuments,
            sqlx::query_file!(
                "src/documents/fetch.sql",
                scope.project.as_str(),
                scope.dataset.as_str(),
                &texts as &[&str],
                &requested.bases as &[&str],
            )
            .fetch_all(&mut *conn),
            |rows| rows.len() as u64,
        )
        .await?;
    let acl_mode = match rows.first().map(|row| row.acl_mode.clone()) {
        None => return Err(StoreError::ProjectNotFound),
        Some(None) => return Err(StoreError::DatasetNotFound(scope.clone())),
        Some(Some(mode)) => decode::<AclMode>("datasets.acl_mode", mode)?,
    };
    let wanted: HashSet<&str> = texts.iter().copied().collect();
    let mut found = Found::default();
    for row in rows {
        // A dataset without matching documents yields one row without them.
        if let (Some(id), Some(body)) = (row.id, row.body) {
            found.add(&wanted, id, body)?;
        }
    }
    requested.assemble(found, &access_for(acl_mode))
}

/// The request, deduplicated, in the shapes the statement binds.
struct Requested<'r> {
    /// Each requested id once, in request order, with its text (`$3` for
    /// the document ids).
    ids: Vec<(&'r RequestedId, String)>,
    /// Published ids whose variants are wanted too (`$4`).
    bases: Vec<&'r str>,
    include_all_versions: bool,
}

impl<'r> Requested<'r> {
    fn new(request: &'r FetchRequest) -> Self {
        let mut seen = HashSet::with_capacity(request.ids.len());
        let ids: Vec<(&RequestedId, String)> = request
            .ids
            .iter()
            .filter(|id| seen.insert(*id))
            .map(|id| (id, id.text().into_owned()))
            .collect();
        let bases = if request.include_all_versions {
            ids.iter()
                .filter_map(|(id, _)| match id {
                    RequestedId::Document(id) if *id.variant() == DocumentVariant::Published => {
                        Some(id.base())
                    }
                    RequestedId::Document(_) | RequestedId::Unnamable(_) => None,
                })
                .collect()
        } else {
            Vec::new()
        };
        Self {
            ids,
            bases,
            include_all_versions: request.include_all_versions,
        }
    }

    /// One entry per requested id, in request order.
    ///
    /// For ID-only access (`All`, `PublicRootIds`, `Nothing`, allow-all or
    /// deny-all grants), denied ids are `OmitReason::Permission` whether or
    /// not a document exists. For a filtered [`ReadGrant`](super::ReadGrant),
    /// an ungranted document is omitted with `OmitReason::Existence` —
    /// indistinguishable from a missing document so existence is never leaked.
    fn assemble(&self, mut found: Found, access: &ReadAccess) -> Result<Vec<Fetched>, StoreError> {
        let filtered_grant = access.needs_body();
        let mut out = Vec::with_capacity(self.ids.len() + found.variants.len());
        for (requested, text) in &self.ids {
            if !filtered_grant && !access.allows(text) {
                out.push(omitted(text, OmitReason::Permission));
                continue;
            }
            let id = match requested {
                RequestedId::Document(id) => id,
                RequestedId::Unnamable(_) => {
                    out.push(omitted(text, OmitReason::Existence));
                    continue;
                }
            };
            match found.requested.remove(text.as_str()) {
                Some(body)
                    if !filtered_grant || access.allows_json_body(text, body.as_json())? =>
                {
                    out.push(Fetched::Found {
                        id: id.clone(),
                        body,
                    });
                }
                Some(_) | None => out.push(omitted(text, OmitReason::Existence)),
            }
            if !self.include_all_versions || *id.variant() != DocumentVariant::Published {
                continue;
            }
            if let Some(mut variants) = found.variants.remove(id.base()) {
                variants.sort_unstable_by(|a, b| a.0.cmp(&b.0));
                for (v_text, v_id, v_body) in variants {
                    let allowed = if filtered_grant {
                        access.allows_json_body(&v_text, v_body.as_json())?
                    } else {
                        access.allows(&v_text)
                    };
                    if allowed {
                        out.push(Fetched::Found {
                            id: v_id,
                            body: v_body,
                        });
                    }
                }
            }
        }
        Ok(out)
    }
}

fn omitted(id: &str, reason: OmitReason) -> Fetched {
    Fetched::Omitted {
        id: id.to_owned(),
        reason,
    }
}

/// The rows read, split into requested ids and the other variants of
/// requested published ids (by base id).
#[derive(Default)]
struct Found {
    requested: HashMap<String, DocumentBody>,
    variants: HashMap<String, Vec<(String, DocumentId, DocumentBody)>>,
}

impl Found {
    fn add(&mut self, wanted: &HashSet<&str>, id: String, body: String) -> Result<(), StoreError> {
        let body =
            DocumentBody::from_json(body).map_err(|error| StoreError::InvalidStoredValue {
                column: "documents.body",
                value: id.clone(),
                reason: error.to_string(),
            })?;
        if wanted.contains(id.as_str()) {
            self.requested.insert(id, body);
            return Ok(());
        }
        let parsed: DocumentId = decode("documents.id", id.clone())?;
        self.variants
            .entry(parsed.base().to_owned())
            .or_default()
            .push((id, parsed, body));
        Ok(())
    }
}
