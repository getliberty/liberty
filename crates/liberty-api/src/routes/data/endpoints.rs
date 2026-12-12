//! `/v{version}/data/{operation}/{dataset}[/…]`, `/v{version}/ping` and the
//! query of a dataset addressed by path
//! (`/v{version}/projects/{project}/datasets/{dataset}/query`).
//! Query, doc, export, listen, live and ping are served, mutate since M2 W6a
//! (mutate and live also by path, as query is), actions since M2 W6b; remaining operations
//! keep the catch-all 501 rows. History is its own family (`routes::history`).

use super::{actions, doc, export, listen, live, mutate, ping, query, references};
use crate::framework::{EndpointSpec, Scope};

/// The data endpoint family.
pub(crate) const ENDPOINTS: &[EndpointSpec] = &[
    query::ENDPOINT,
    query::PROJECT_PATH_ENDPOINT,
    doc::ENDPOINT,
    export::ENDPOINT,
    listen::ENDPOINT,
    live::ENDPOINT,
    live::PROJECT_PATH_ENDPOINT,
    mutate::ENDPOINT,
    mutate::PROJECT_PATH_ENDPOINT,
    actions::ENDPOINT,
    references::ENDPOINT,
    ping::DATA_PING,
    ping::PING,
    EndpointSpec::not_implemented("/{version}/data/{operation}/{dataset}", Scope::Dataset),
    EndpointSpec::not_implemented(
        "/{version}/data/{operation}/{dataset}/{*rest}",
        Scope::Dataset,
    ),
];
