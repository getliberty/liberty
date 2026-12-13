//! `/v{version}/projects[/…]` (`POST /projects` creates one),
//! `/v{version}/datasets[/…]` and
//! `/v{version}/features`: project metadata, datasets, ACLs, grants,
//! feature flags, embeddings settings and per-user preferences. Other project paths keep the
//! catch-all 501 row; fixed answers live in the inert table.

use http::Method;
use liberty_auth::ProjectPermission;

use super::{acl, create, datasets, embeddings, features, grants, preferences, schemas};
use crate::extract::{HostCaller, ProjectCaller};
use crate::framework::{AuthNeed, EndpointSpec, MethodCommands, Scope};

const V: Scope = Scope::Versioned;

/// `PUT|PATCH|DELETE` on a dataset: its management commands, admitted as
/// the dataset managers of the request's project always were.
const DATASET_WRITES: AuthNeed = AuthNeed::project_management(
    ProjectPermission::ManageDatasets,
    datasets::DATASET_COMMANDS,
);

/// The projects endpoint family.
pub(crate) const ENDPOINTS: &[EndpointSpec] = &[
    EndpointSpec::route(
        "/{version}/projects",
        V,
        AuthNeed::authenticated_or_management(
            MethodCommands::NONE.post::<liberty_manage::projects::Create>(),
        ),
        create::collection_route,
    )
    .fallback_501(),
    EndpointSpec::route(
        "/{version}/projects/{project}",
        V,
        AuthNeed::authenticated_after_lookup_or_management(
            MethodCommands::NONE
                .patch::<liberty_manage::projects::Update>()
                .delete::<liberty_manage::projects::Delete>(),
        ),
        create::item_route,
    )
    .not_found_methods(&[Method::POST])
    .fallback_501(),
    EndpointSpec::route(
        "/{version}/projects/{project}/datasets",
        V,
        AuthNeed::Authenticated,
        datasets::of_project_route,
    )
    .fallback_501(),
    EndpointSpec::route(
        "/{version}/projects/{project}/datasets/{dataset}",
        V,
        DATASET_WRITES,
        datasets::dataset_route::<ProjectCaller>,
    )
    .fallback_501(),
    EndpointSpec::route(
        "/{version}/projects/{project}/datasets/{dataset}/acl",
        V,
        AuthNeed::ReadAccess,
        acl::route,
    )
    .fallback_501(),
    EndpointSpec::route(
        "/{version}/projects/{project}/datasets/{dataset}/settings/embeddings",
        V,
        AuthNeed::ProjectAdminToChange(ProjectPermission::ManageDatasets),
        embeddings::route::<ProjectCaller>,
    )
    .fallback_501(),
    EndpointSpec::route(
        "/{version}/projects/{project}/datasets/{dataset}/schemas",
        V,
        AuthNeed::ProjectAdmin(ProjectPermission::ManageSchemas),
        schemas::collection_route,
    )
    .fallback_501(),
    EndpointSpec::route(
        "/{version}/projects/{project}/datasets/{dataset}/schemas/{schema}",
        V,
        AuthNeed::ProjectAdmin(ProjectPermission::ManageSchemas),
        schemas::item_route,
    )
    .fallback_501(),
    EndpointSpec::route(
        "/{version}/projects/{project}/roles",
        V,
        AuthNeed::Authenticated,
        grants::roles_route,
    )
    .fallback_501(),
    EndpointSpec::route(
        "/{version}/projects/{project}/grants",
        V,
        AuthNeed::Public,
        grants::route,
    )
    .fallback_501(),
    EndpointSpec::route(
        "/{version}/projects/{project}/users/me/preferences",
        V,
        AuthNeed::Authenticated,
        preferences::collection_route,
    )
    .fallback_501(),
    EndpointSpec::route(
        "/{version}/projects/{project}/users/me/preferences/{key}",
        V,
        AuthNeed::Authenticated,
        preferences::key_route,
    )
    .fallback_501(),
    EndpointSpec::not_implemented("/{version}/projects/{project}/{*rest}", V),
    EndpointSpec::route(
        "/{version}/aliases",
        V,
        AuthNeed::management::<liberty_manage::datasets::AliasList>(),
        datasets::aliases_route,
    )
    .fallback_501(),
    EndpointSpec::route(
        "/{version}/datasets",
        V,
        AuthNeed::Authenticated,
        datasets::of_host_route,
    )
    .fallback_501(),
    EndpointSpec::route(
        "/{version}/datasets/{dataset}",
        V,
        DATASET_WRITES,
        datasets::dataset_route::<HostCaller>,
    )
    .fallback_501(),
    EndpointSpec::route(
        "/{version}/datasets/{dataset}/settings/embeddings",
        V,
        AuthNeed::ProjectAdminToChange(ProjectPermission::ManageDatasets),
        embeddings::route::<HostCaller>,
    )
    .fallback_501(),
    EndpointSpec::route(
        "/{version}/features",
        V,
        AuthNeed::Authenticated,
        features::route,
    )
    .fallback_501(),
];
