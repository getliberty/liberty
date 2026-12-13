//! The webhooks family's routes: `/hooks/projects/<p>` lists (`GET`,
//! `hook.list`) and creates (`POST`, `hook.create`);
//! `/hooks/projects/<p>/<hook>` reads (`GET`, `hook.get`), edits (`PATCH`,
//! `hook.update`) and deletes (`DELETE`, `hook.delete`);
//! `…/<hook>/messages` (`hook.messages`), `…/<hook>/attempts` and
//! `…/<hook>/messages/<m>/attempts` (`hook.attempts`) and
//! read the delivery log; `/hooks/projects/<p>/attempts/<a>`
//! (`hook.attempt`) answers 404, as the reference does for document hooks.

use liberty_manage::hooks::{Attempt, Attempts, Create, Delete, Get, List, Messages, Update};

use super::{handlers, logs};
use crate::framework::{AuthNeed, EndpointSpec, MethodCommands, Scope};

const V: Scope = Scope::Versioned;

pub(in crate::routes) const ENDPOINTS: &[EndpointSpec] = &[
    EndpointSpec::route(
        "/{version}/hooks/projects/{project}",
        V,
        AuthNeed::management_collection::<List, Create>(),
        handlers::collection_route,
    )
    .fallback_501(),
    EndpointSpec::route(
        "/{version}/hooks/projects/{project}/{hook}",
        V,
        AuthNeed::management_methods(
            MethodCommands::NONE
                .get::<Get>()
                .patch::<Update>()
                .delete::<Delete>(),
        ),
        handlers::item_route,
    )
    .fallback_501(),
    EndpointSpec::route(
        "/{version}/hooks/projects/{project}/attempts/{attempt}",
        V,
        AuthNeed::management::<Attempt>(),
        logs::attempt_route,
    )
    .fallback_501(),
    EndpointSpec::route(
        "/{version}/hooks/projects/{project}/{hook}/messages",
        V,
        AuthNeed::management::<Messages>(),
        logs::messages_route,
    )
    .fallback_501(),
    EndpointSpec::route(
        "/{version}/hooks/projects/{project}/{hook}/attempts",
        V,
        AuthNeed::management::<Attempts>(),
        logs::attempts_route,
    )
    .fallback_501(),
    EndpointSpec::route(
        "/{version}/hooks/projects/{project}/{hook}/messages/{message}/attempts",
        V,
        AuthNeed::management::<Attempts>(),
        logs::message_attempts_route,
    )
    .fallback_501(),
];
