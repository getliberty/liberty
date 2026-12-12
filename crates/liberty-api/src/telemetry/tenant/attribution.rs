//! The tenant rule (plan `2026-12-04-observability` §3): metrics name a
//! (project, dataset) pair only after a 2xx whose handler proved the pair
//! exists and the caller may use it (`request::TenantProven`), so a client
//! spraying hosts or dataset names creates no series; at most
//! `max_tenants` pairs are named per process, later ones share one
//! `_overflow` bucket. No eviction: a restart clears the table. The table
//! itself is `table::TenantTable`.

use axum::response::Response;
use liberty_core::telemetry::{AttributeKey, TenantPlaceholder};

use super::super::{Attribute, AttributeValue, request};

/// How the request completed, as far as the tenant rule cares: a success
/// proves the pair exists and the caller could use it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Completion {
    /// A 2xx response.
    Success,
    /// Any other response.
    Failure,
}

impl Completion {
    /// How `response` completed: a success only when it is a 2xx that
    /// carries its handler's proof of the tenant
    /// ([`TenantProven`](super::request::TenantProven)); a bare 2xx proves
    /// nothing (the dataset ping answers 200 for any name).
    pub(crate) fn of(response: &Response) -> Self {
        let proven = response
            .extensions()
            .get::<request::TenantProven>()
            .is_some();
        if response.status().is_success() && proven {
            Self::Success
        } else {
            Self::Failure
        }
    }
}

/// Which tenant a request's metrics are recorded under. `Copy`: admitted
/// names are interned for the life of the process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TenantAttribution {
    /// An admitted pair; `dataset` is `None` for a project-only endpoint.
    Admitted {
        /// The project id, interned.
        project: &'static str,
        /// The dataset name, interned.
        dataset: Option<&'static str>,
    },
    /// The pair has not had a successful response.
    Unresolved,
    /// The pair succeeded after the table was full.
    Overflow,
}

impl TenantAttribution {
    /// The `liberty.project` and `liberty.dataset` attributes.
    pub fn attributes(self) -> [Attribute; 2] {
        use AttributeValue::{Placeholder, Tenant};
        let (project, dataset) = match self {
            Self::Admitted { project, dataset } => (
                Tenant(project),
                dataset.map_or(Placeholder(TenantPlaceholder::NoDataset), Tenant),
            ),
            Self::Unresolved => (
                Placeholder(TenantPlaceholder::Unresolved),
                Placeholder(TenantPlaceholder::Unresolved),
            ),
            Self::Overflow => (
                Placeholder(TenantPlaceholder::Overflow),
                Placeholder(TenantPlaceholder::Overflow),
            ),
        };
        [
            Attribute {
                key: AttributeKey::LibertyProject,
                value: project,
            },
            Attribute {
                key: AttributeKey::LibertyDataset,
                value: dataset,
            },
        ]
    }
}
