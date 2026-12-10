//! Liberty's management plane: organizations, projects, datasets, CORS
//! origins, robot tokens, members, GraphQL deploys and webhooks, as one
//! typed command catalog that every front end is generated from, and one
//! service pipeline every call runs.
//!
//! # Architecture
//! [`catalog`] lists every command once: its name, [`Effect`],
//! [`Requirement`] (a Sanity-named [`ResourcePermission`] on the target or
//! as a list filter, a direct project permission, instance administration, the presented credential, or
//! the local operator), [`TargetLevel`], the [`ApiFamily`] of Sanity's HTTP
//! API that serves it (host and CLI API version), its [`Exposure`] to the
//! generated [`FrontEnd`]s, and the JSON Schemas of its input and output.
//! Each command's input is a type in its area module (`cors::Add`);
//! [`Command`] ties the type to its row and yields its [`Target`];
//! [`Handler`] is its behaviour. Read-only discovery returns
//! [`organizations::Summary`], [`projects::Summary`], [`datasets::Summary`] and
//! [`schemas::Summary`] from tenant-scoped queries. Organization and project
//! lists filter by catalog grant before paging. [`cors`] holds the one origin model:
//! `CorsOrigin` (parsed and normalised as the Sanity CLI does) and
//! `OriginSet`, a project's origins compiled for the per-request CORS
//! decision. [`webhook`] holds the pure webhook model: a hook's settings,
//! its rule compiled once with `liberty-groq`, the signature
//! `@sanity/webhook` verifies, a delivery's headers and the SSRF network
//! policy. [`secrets`] seals the secrets Liberty must read back (webhook
//! signing secrets and header values): `Sealed<T>`, envelope encryption
//! under a key-encryption key from the `KeyProvider` port (`LocalKeyFile`
//! adapter).
//!
//! [`Service`] runs every call through one pipeline: exposure and rate
//! limit (`limit`, fixed memory) → scope (the store resolves the caller's
//! `TenantScope` from its [`Memberships`] on the call's transaction, and
//! [`Target::resolve_in`] admits the target: one outside the scope is
//! [`TargetNotFound`], the answer a missing one gets) → authorize (the
//! row's requirement against what the built-in roles' [`PermissionSet`]s
//! give the caller at the [`Admitted`] target) → validate (input, then the
//! confirmation of a destructive command on the CLI, MCP and console, bound to the
//! [`RowIdentity`] of the row it deletes) → a dry-run
//! plan, or apply with its [`AuditEvent`] in that one transaction. Its I/O
//! is the store's `ManageCatalog`, through the `ScopeIssuer` only the
//! service holds, and the [`MembershipSource`] port. A command's `apply`
//! gets the [`Call`] it runs as (principal, held grants, scope) and the
//! [`ManageTx`] connection, never the audit row or the commit. A
//! [`CallContext`] is built only from a proof of who calls:
//! [`Authenticated`] (only the principal resolver builds one) for HTTP and
//! MCP, `LocalCli` (feature `local-cli`, which only `liberty-server`
//! enables) for the `liberty` CLI. Sanity's HTTP routes (`liberty-api`),
//! the `liberty` CLI (`liberty-server`) and the MCP server
//! (`liberty-mcp`) are adapters over the service and never implement a
//! command's behaviour. Memberships from the store and the webhook
//! commands join with the tasks of plan `2026-12-04-mgmt-plane` (MF2,
//! MH1); until a command's task lands, its output is
//! [`NotImplemented`] and it answers [`Error::NotImplemented`].
//!
//! ## Invariants
//! - **The catalog is the one home** of a command's name, effect,
//!   authorization, target level, API family and exposure; front ends and
//!   the pipeline read it, none lists commands. (checked: `catalog` tests;
//!   review)
//! - **Permission names are Sanity's** (`sanity.project.cors`, `invite`,
//!   `deployStudio`); instance administration is a separate requirement,
//!   never a Sanity resource. (checked: `resource_permissions_render_sanity_names`)
//! - **A grant is at its target's level**; lists filter by grant.
//!   (checked: `requirement_levels_match_target_levels`,
//!   `visibility_alone_does_not_grant_discovery`)
//! - **Audit prune, key changes and webhook networks are CLI-only**, never
//!   MCP, and the pipeline refuses a command its front end does not offer.
//!   (checked: `audit_keys_and_networks_are_never_changed_over_mcp`,
//!   `cli_only_command_is_refused_over_mcp`)
//! - **One origin parser**: every CORS origin is a `cors::CorsOrigin`;
//!   `*` never allows credentials. (checked: `tests/it/cors_properties.rs`)
//! - **No secret is stored, logged or serialized in clear**: a stored
//!   secret is a `secrets::Sealed`, bound to its row; `Debug` and serde
//!   never show it; keys are wiped on drop. (checked: `tests/it/secrets.rs`)
//! - **Every command input refuses unknown fields.** (checked:
//!   `every_catalog_entry_has_schemas`, `run_named_rejects_unknown_fields`)
//! - **The caller is unforgeable by type**: a front end cannot claim a
//!   principal or the local operator, and the local operator exists only
//!   on the CLI. The one mapping, `ResolvedCaller::for_project`, turns an
//!   identity the HTTP data-plane authenticator checked into a member of
//!   that one project with the roles it holds there, never more. (checked: the `compile_fail` example in
//!   `principal/credential.rs`, tidy `gated-feature`; human review)
//! - **A refused input names the field, never the value**; decoding comes
//!   before scope and is not audited. (checked:
//!   `input_errors_never_echo_the_value`; human review)
//! - **A target outside the caller's tenancy is `NotFound`**, the same as a
//!   missing one, and is audited as a denial. (checked:
//!   `foreign_target_is_not_found_not_forbidden`; human review)
//! - **A change and its audit row commit together**; a dry run writes
//!   nothing; a refusal's audit row commits in the call's own transaction.
//!   (checked: `audit_row_in_same_transaction`,
//!   `dry_run_writes_nothing_and_returns_the_planned_audit_row`)
//! - **Audit rows hold only [`Auditable`] values**, an allowlist by type:
//!   no free text, token or secret. (checked: `audit_never_contains_secrets`,
//!   the `compile_fail` example in `audit/redact.rs`; human review)
//! - **A confirmation deletes only the row it was asked about**: the
//!   pipeline compares the answer's [`RowIdentity`] with the row's, read in
//!   the transaction that deletes it, so a replayed answer finds nothing or
//!   is `ConfirmationStale`. (checked:
//!   `confirmation_binds_the_row_it_was_asked_about`; human review)
//! - **Rate-limit memory is fixed**, whatever the number of callers, and
//!   concurrent calls each count. (checked: `limit` tests; human review)
//! - **A target outside the caller's scope is `NotFound`**, never
//!   `Forbidden`, for every command. (checked:
//!   `tenant_isolation_holds_for_every_command`,
//!   `every_command_has_a_tenancy_case`; human review: tenancy)
//! - **Webhook secrets and custom header values never print**: no `Debug`
//!   or serde output shows them. (checked:
//!   `secret_and_header_values_never_in_debug`)
//! - **Webhooks reach only public addresses** unless an instance
//!   administrator allowed the range. (checked:
//!   `network_policy_refuses_private_loopback_and_link_local`)
//!
//! ## API boundary
//! Public: `catalog`, `CatalogEntry`, `CommandName`, `Effect`, `Exposure`,
//! `FrontEnd`, `Requirement`, `TargetLevel`, `ApiFamily`, `HostRoute`,
//! `Command`, `NotImplemented`, `Target`, `TargetNotFound`, `Admitted`,
//! `Resource`, `ResourceLevel`,
//! `Action`, `ResourcePermission`, `UnknownPermissionName`, `PermissionSet`,
//! `ProjectRole`, `OrganizationRole`, `Memberships`,
//! `OrganizationMembership`, `ProjectMembership`, `Principal`,
//! `Authenticated`, `ProjectIdentity`, `LocalCli` (feature `local-cli`), `PrincipalResolver`,
//! `ConsoleAuth`, `ResolvedCaller` (with `ResolvedCaller::for_project` and
//! `ProjectCallerError`), `ResolveError`, `CredentialSource`, `Credentials` and
//! `MalformedAuthorization` (re-exported from `liberty-auth`),
//! `StoreCredentialSource`, `StoreMembershipSource`,
//! `Service`, `CallContext`, `Channel`, `ClientKey`, `RequestId`, `Mode`,
//! `Outcome`, `Confirm`, `ConfirmQuestion`, `ConfirmAnswer`, `RowIdentity`, `Handler`, `Validate`, `Call`, `Applied`,
//! `MembershipSource`, `ManageTx`,
//! `AuditEvent`, `AuditOutcome`, `Auditable` (sealed), `Subject`, `Change`,
//! `Fields`, the command modules
//! (`content`, `organizations`, `org_members`, `projects`, `datasets`, `schemas`, `cors`, `tokens`, `members`, `invites`,
//! `access_requests`, `permissions`,
//! `graphql`, `hooks`, `instance`), `secrets`, `webhook`, `Error`,
//! `Missing`, `Conflict`, `ValidationError`, `InputError`, `Result`.
//! Consumers (planned): `api`, `server`, `mcp`, `testkit`; MF2 adapts the
//! store's membership tables to `MembershipSource`. Human review required
//! (authorization, tenancy, audit, rate limits, webhook signature, SSRF and
//! secrets).
//!
//! ## Testing
//! Narrowest loop: `cargo nextest run -p liberty-manage -E 'test(<name>)'`.

#![warn(missing_docs)]
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::todo,
    clippy::unimplemented
)]

mod audit;
mod catalog;
mod command;
pub mod cors;
mod error;
mod limit;
mod policy;
mod principal;
pub mod secrets;
mod service;
mod tenancy;
pub mod webhook;

pub use audit::{AuditEvent, AuditOutcome, Auditable, Change, Fields, Subject};
pub use catalog::{
    ApiFamily, CatalogEntry, Command, CommandName, Effect, Exposure, FrontEnd, HostRoute,
    NotImplemented, Requirement, TargetLevel, catalog,
};
pub use command::{
    access_requests, content, datasets, graphql, hooks, instance, invites, me, members,
    org_members, organizations, permissions, projects, schemas, tokens,
};
pub use error::{Conflict, Error, InputError, Missing, Result, ValidationError};
// `PrincipalResolver` takes these; re-exported so a front end (MCP) parses
// the `Authorization` header with auth's one parser without its own edge.
pub use liberty_auth::{Credentials, MalformedAuthorization};
pub use policy::{
    Action, Memberships, OrganizationMembership, OrganizationRole, PermissionSet,
    ProjectMembership, ProjectRole, Resource, ResourceLevel, ResourcePermission,
    UnknownPermissionName,
};
#[cfg(feature = "local-cli")]
pub use principal::LocalCli;
pub use principal::{
    Authenticated, ConsoleAuth, CredentialSource, Presented, Principal, PrincipalResolver,
    ProjectCallerError, ProjectIdentity, ResolveError, ResolvedCaller, StoreCredentialSource,
    StoreMembershipSource,
};
pub use service::{
    Applied, Call, CallContext, Channel, ClientKey, Confirm, ConfirmAnswer, ConfirmQuestion,
    Handler, ManageTx, MembershipSource, Mode, Outcome, RequestId, RowIdentity, Service, Validate,
};
pub use tenancy::{Admitted, Target, TargetNotFound};
