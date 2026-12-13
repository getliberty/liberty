//! The CORS family's routes: `/projects/<p>/cors` lists (`GET`, `cors.list`)
//! and adds (`POST`, `cors.add`); `/projects/<p>/cors/<id>` deletes
//! (`DELETE`, `cors.delete`).

use liberty_manage::cors::{Add, Delete, List};

use super::origins;
use crate::framework::{AuthNeed, EndpointSpec, Scope};

const V: Scope = Scope::Versioned;

pub(in crate::routes) const ENDPOINTS: &[EndpointSpec] = &[
    EndpointSpec::route(
        "/{version}/projects/{project}/cors",
        V,
        AuthNeed::management_collection::<List, Add>(),
        origins::collection_route,
    )
    .fallback_501(),
    EndpointSpec::route(
        "/{version}/projects/{project}/cors/{id}",
        V,
        AuthNeed::management::<Delete>(),
        origins::item_route,
    )
    .fallback_501(),
];
