//! Identity and access: who a request acts as (tokens, dev login, passwords,
//! sessions) and what it may read or write (roles, compiled grants, read
//! visibility).
//!
//! # Architecture
//!
//! [`Authenticator`] is the port the API calls once per request with the
//! resolved project and the presented [`Credentials`] (parsed from the
//! `Authorization` header by [`Credentials::from_headers`], the one parser
//! every HTTP front uses); implementations are
//! [`NoTokens`] (no tokens configured), [`DevTokenAuthenticator`] (one
//! configured [`DevToken`] for the dev user), [`TokenAuthenticator`]
//! (project tokens read through the [`TokenSource`] port, the store's
//! token table in production, behind a short-lived cache; the dev token
//! first when configured), [`SessionAuthenticator`] (Bearer sessions in
//! `public.sessions`, M5-A1), [`AnyOf`] (generic fallback) and [`DataPlane`]
//! (the [`data_plane`] composition `serve` runs, hashing a bearer once for
//! both sources).
//! [`Authenticator::reach`] answers every project credentials are valid in
//! at once ([`ProjectReach`]), so a project list never authenticates once
//! per project.
//! Data-plane readers share concurrent reads within each credential kind
//! and project, and serve a cached credential of a project only while the
//! project's access generation has not moved, and a cached session only
//! while it still authenticates ([`AccessGenerations`]).
//! Management's [`BoundedLookups`] uses the same lookup bound
//! but only caches refusals, so accepted credentials are checked again.
//! [`Authenticator::forget_robot`] drops a deleted or rotated robot's cached
//! answers on this node at once (elsewhere a deleted or rotated robot's
//! project answers end with its projects' access generations; its
//! global-host answers live at most `AuthLimits::token_cache_ttl`). [`RobotToken`] is a robot's token (shown
//! once, digest stored; the `token.*` management commands create robots);
//! [`InviteCode`] is the accept code
//! of a project invitation. [`DevLogin`] trades one-time sids
//! for the dev token, to logins that present the per-start [`LoginSecret`].
//! [`PasswordAuthenticator`] verifies Studio and console passwords with shared
//! quotas and issues credentials bound to their [`PasswordSession`] purpose.
//! `password` holds [`Password`], [`PasswordHash`], [`PasswordVerifier`] and
//! Argon2id hashing/verify interfaces (`validate_params`, `hash_password`,
//! `verify_password`);
//! `session` holds [`SessionToken`], [`IssuedSession`], [`SessionAuthenticator`]
//! and [`FailureThrottle`]. A [`Role`] lists its [`Permission`]s;
//! [`authorize`] checks them for an [`Identity`], [`read_access`] turns it
//! and a dataset's ACL mode into the store's `ReadAccess`, and
//! [`dataset_grants`] into the `…/acl` rows; `grants` adds [`RoleDefinition`],
//! [`GrantSpec`], [`PermissionSet`], [`RoleName`], [`CompiledGrants`] and
//! [`builtin_role_names`] / [`builtin_definition`] for M5-G1.
//!
//! ## Invariants
//!
//! - **A token is bound to its projects:** an authenticator never accepts a
//!   token for a project it was not issued for. A project token is valid in
//!   its one project only (its host, or the global host with its
//!   `X-Sanity-Project-ID`). The dev token is a user token: valid on the
//!   global host and its configured projects only. (checked: `dev/token.rs`
//!   tests, `tests/it/tokens.rs`, api `control/access/tokens.rs`; human review)
//! - **A reach agrees with `authenticate`:** [`Authenticator::reach`] names
//!   exactly the projects `authenticate(Some(project), …)` accepts, without
//!   a lookup per project (a session: its direct memberships; the dev
//!   token: its projects; a robot token: none without a named project).
//!   (checked: `any_of` tests, `tests/it/any_of.rs`, api
//!   `control/projects/list.rs`; human review)
//! - **Secrets are kept and compared as SHA-256 digests in constant time**
//!   (`subtle`, one implementation: `secret.rs`). (checked: `secret`,
//!   `dev/token.rs` tests; human review)
//! - **A deleted project token stops working within
//!   `AuthLimits::token_cache_ttl`**, and a failed token lookup is an
//!   error, never a refusal. (checked: `tests/it/tokens.rs`, server
//!   `tests/it/token_cli/revoke.rs` over the real table; human review)
//! - **A changed or removed membership reaches cached credentials within
//!   one `AuthLimits::access_revalidate` plus one statement** on every
//!   node whose authenticators share an [`AccessGenerations`] the server
//!   revalidates: a cached credential is served only while its project's
//!   access generation has not moved past its stamp, and never after a
//!   failed revalidation or once no pass succeeded within two periods plus
//!   `AuthLimits::access_pass_budget`. A rotated robot token moves its
//!   projects' generations too, and an open listener also ends when its
//!   credentials expire. (checked: `generations` tests,
//!   `tests/it/sessions/generations.rs`, `tests/it/table/revocation.rs`
//!   over the real tables, api `tests/it/console/members.rs` with open
//!   listeners, server `tests/it/background/revocation.rs` across two
//!   nodes; human review)
//! - **Anonymous callers and roles without the permission never write**:
//!   [`authorize`] is the one check for documents, [`authorize_project`]
//!   for the project itself (dataset and GraphQL management also apply
//!   to direct Developer memberships). (checked: `tests/it/permissions.rs`, `role` tests,
//!   api `write_access` and `control/access/project_admin.rs` tests; human review)
//! - **Anonymous never reads dotted ids** and reads nothing of private
//!   datasets. (checked: `access` tests)
//! - **A stranger reads as anonymous**: a signed-in caller holding no role
//!   in the project is served [`anonymous_access`] and refused
//!   [`AccessDenied::NoRole`] (403) by [`authorize_member`], the one
//!   membership rule (decision `2026-12-18-session-admission-fix`).
//!   (checked: `access` tests, api `tests/it/control/login/sessions/non_members.rs`,
//!   `graphql/strangers.rs`, `assets_authz/strangers.rs`; human review)
//! - **Tokens, passwords, password hashes, sids and token digests never
//!   appear in logs or `Debug` output.** (checked: `credentials`,
//!   `dev/token.rs`, `dev/login.rs`, `password/password.rs`, `session/token.rs`
//!   tests)
//! - **A dev login starts only with the login secret**, compared by
//!   SHA-256 digest in constant time. (checked: `dev/login_secret.rs`,
//!   `dev/login.rs` tests; human review)
//! - **A sid is single use and expires after
//!   [`AuthLimits::sid_ttl`](liberty_core::AuthLimits::sid_ttl).** (checked:
//!   `sid_exchange/` and `dev/login.rs` tests)
//!
//! ## API boundary
//!
//! Public: `Authenticator`, `AuthFuture`, `ExpiryFuture`, `AuthError`, `ProjectReach`,
//! `ReachFuture`, `DataPlane`, `data_plane`, `NoTokens`, `AnyOf`,
//! `Credentials`, `MalformedAuthorization`, `Identity`, `User`, `AuthPrincipal`, `Role`, `UnknownRole`,
//! `BuiltinRole` (the one table of the five built-in role names), `NotBuiltinRole`, `read_access`,
//! `history_access`, `write_grants`, `anonymous_access`,
//! `authorize`, `authorize_member`, `authorize_project`, `ProjectPermission`, `AccessDenied`,
//! `DevLogin`, `LoginSecret`, `LoginSecretError`, `DevToken`,
//! `DevTokenError`, `DevTokenAuthenticator`, `TokenAuthenticator`,
//! `TokenSource`, `RobotToken`, `Grant`,
//! `Permission` (re-exported from `liberty-core`, its one home), `dataset_grants`, `RoleName`, `RoleNameError`,
//! `MAX_ROLE_NAME_BYTES`, `PermissionSet`, `GrantSpec`, `RoleDefinition`,
//! `GrantCompiler`, `GrantError`, `LoadedRoles`, `CompiledGrants`, `RoleScheduledPublishAuthorizer`,
//! `builtin_role_names`, `builtin_role_labels`, `builtin_definition`, `builtin_compiled`,
//! `addon_grants_for_role`, `Password`, `PasswordHash`,
//! `PasswordAuthenticator`, `PasswordSession`, `PasswordLoginError`, `LoginError`,
//! `PasswordVerifier`, `Verified`, `PasswordError`, `validate_params`,
//! `hash_password`, `verify_password`, `SESSION_PROVIDER`,
//! `SessionToken`, `IssuedSession`, `SessionSource`, `SessionAuthenticator`,
//! `ClientKey`, `Throttled`, `ThrottleError`, `FailureThrottle`,
//! `DEFAULT_MAX_PENDING_SIDS`, `SessionId`, `SidExchange`, `SidExchangeError`,
//! `LoginRedirect`, `RedirectError`,
//! `token_sha256`, `BoundedLookups`, `BoundedLookupError`,
//! `AccessGenerations`, `AccessChanges`, `AccessChange`, `Revalidation`, `RevalidationError`,
//! `GenerationSource`, `GenerationsFuture`, `LiveSessionsFuture`, `AccessTokenVerifier`, `KeySetError`, `TokenDenied`, `VerifiedAccess`.
//! Browser login: `IdTokenVerifier`, `InvalidIdToken`, `VerifiedIdentity`,
//! `OidcConfig`, `OidcProvider`, `OidcError`, `OidcStart`, `OidcLogin`.
//! Consumers: `api`, `manage` (re-exports `Credentials` and
//! `MalformedAuthorization` for `mcp`), `server`, `testkit`. Human review required.
//!
//! - `oauth`: pinned JWT verification for separate resource and browser profiles.
//!
//! ## Testing
//!
//! `cargo nextest run -p liberty-auth`.

#![warn(missing_docs)]
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::todo,
    clippy::unimplemented
)]

mod access;
mod any_of;
mod authenticator;
mod cache;
mod credentials;
mod dev;
mod generations;
mod grants;
mod identity;
mod oauth;
mod password;
mod reach;
mod role;
mod secret;
mod session;
mod sid_exchange;
mod sync;
mod token;

pub use access::{
    AccessDenied, anonymous_access, authorize, authorize_member, authorize_project, history_access,
    read_access, write_grants,
};
pub use any_of::{AnyOf, DataPlane, data_plane};
pub use authenticator::{AuthError, AuthFuture, Authenticator, ExpiryFuture, NoTokens};
pub use cache::{BoundedLookupError, BoundedLookups};
pub use credentials::{Credentials, MalformedAuthorization};
pub use dev::{
    DevLogin, DevToken, DevTokenAuthenticator, DevTokenError, LoginSecret, LoginSecretError,
};
pub use generations::{
    AccessChange, AccessChanges, AccessGenerations, GenerationSource, GenerationsFuture,
    LiveSessionsFuture, Revalidation, RevalidationError, Trust,
};
pub use grants::{
    CompiledGrants, Grant, GrantCompiler, GrantError, GrantSpec, LoadedRoles, MAX_ROLE_NAME_BYTES,
    Permission, PermissionSet, RoleDefinition, RoleName, RoleNameError,
    RoleScheduledPublishAuthorizer, addon_grants_for_role, builtin_compiled, builtin_definition,
    builtin_role_labels, builtin_role_names, dataset_grants,
};
pub use identity::{AuthPrincipal, Identity, User};
#[cfg(feature = "testing")]
pub use oauth::TestIssuer;
pub use oauth::{
    AccessTokenVerifier, IdTokenVerifier, InvalidIdToken, KeySetError, OidcConfig, OidcError,
    OidcLogin, OidcProvider, OidcStart, TokenDenied, VerifiedAccess, VerifiedIdentity,
};
pub use password::{
    LoginError, Password, PasswordAuthenticator, PasswordError, PasswordHash, PasswordLoginError,
    PasswordSession, PasswordVerifier, Verified, hash_password, validate_params, verify_password,
};
pub use reach::{ProjectReach, ReachFuture};
pub use role::{BuiltinRole, NotBuiltinRole, ProjectPermission, Role, UnknownRole};
pub use secret::{console_session_tag, oidc_attempt_tag, token_sha256};
pub use session::{
    ClientKey, FailureThrottle, IssuedSession, SESSION_PROVIDER, SessionAuthenticator,
    SessionSource, SessionToken, ThrottleError, Throttled,
};
pub use sid_exchange::{
    DEFAULT_MAX_PENDING_SIDS, LoginRedirect, RedirectError, SessionId, SidExchange,
    SidExchangeError,
};
pub use token::{InviteCode, RobotToken, TOKEN_USER_PREFIX, TokenAuthenticator, TokenSource};
