//! Access API current-user permission checks (2025-07-11).
//! <https://www.sanity.io/docs/http-reference/access-api>

use crate::ParamError;
use liberty_core::{OrganizationId, ProjectId};
use serde::Serialize;
use std::collections::BTreeMap;

/// The requested permission names. The client encodes arrays as repeated
/// query keys (`src/http/requestOptions.ts`), including single-item arrays.
pub struct PermissionNames(pub Vec<String>);

impl PermissionNames {
    /// Consume the decoded query pairs. The request tag is metadata.
    pub fn parse(pairs: Vec<(String, String)>) -> Result<Self, ParamError> {
        const KEY: &str = "permissions";
        let mut names = Vec::new();
        for (key, value) in pairs {
            match key.as_str() {
                KEY if value.trim().is_empty() => {
                    return Err(ParamError::MissingValue { name: KEY });
                }
                KEY => names.push(value),
                "tag" => {}
                _ => return Err(ParamError::Unknown(vec![key])),
            }
        }
        if names.is_empty() {
            return Err(ParamError::MissingValue { name: KEY });
        }
        Ok(Self(names))
    }
}

/// One answer per distinct requested permission.
#[derive(Serialize)]
pub struct PermissionCheck {
    /// Whether the caller holds each named permission.
    pub data: BTreeMap<String, bool>,
}

/// The CLI's global grant map (`GET /users/me/grants`, 2025-01-01).
/// One unconditional grant resource per populated permission type.
/// The management service resolves role unions before this projection.
#[derive(Serialize)]
pub struct UserGrantsResponse {
    organizations: BTreeMap<OrganizationId, Resources>,
    projects: BTreeMap<ProjectId, Resources>,
}

type Actions = BTreeMap<&'static str, Vec<&'static str>>;
type Resources = BTreeMap<&'static str, [GrantResource; 1]>;

#[derive(Serialize)]
struct GrantResource {
    grants: Vec<Grant>,
}

#[derive(Serialize)]
struct Grant {
    name: &'static str,
    params: Params,
}

/// Built-in management actions have no parameters. The client expects
/// an object even when it contains no keys.
#[derive(Serialize)]
struct Params {}

impl UserGrantsResponse {
    /// Wrap resource actions for the CLI's project-selection predicate.
    pub fn new(
        organizations: BTreeMap<OrganizationId, Actions>,
        projects: BTreeMap<ProjectId, Actions>,
    ) -> Self {
        Self {
            organizations: resources(organizations),
            projects: resources(projects),
        }
    }
}

fn resources<K: Ord>(tenants: BTreeMap<K, Actions>) -> BTreeMap<K, Resources> {
    tenants
        .into_iter()
        .map(|(id, actions)| {
            let resources = actions
                .into_iter()
                .map(|(resource, names)| {
                    let grants = names
                        .into_iter()
                        .map(|name| Grant {
                            name,
                            params: Params {},
                        })
                        .collect();
                    (resource, [GrantResource { grants }])
                })
                .collect();
            (id, resources)
        })
        .collect()
}
