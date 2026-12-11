//! Endpoint families (one `ENDPOINTS` table each), the registry that
//! builds the router from them, and the application router in [`app`].
//! - `access`: current-user permission checks.
//! - `cors`: project CORS origins on the global host.
//! - `hooks`: project webhooks on the global host.
//! - `invitations`: project invitations on the global host.
//! - `organizations`: the organization list on the global host.

mod access;
mod app;
mod assets;
mod auth;
mod cdn;
mod collaboration;
mod comments;
mod cors;
mod data;
mod graphql;
mod health;
mod history;
mod hooks;
mod inert;
mod invitations;
mod organizations;
mod presence;
mod projects;
mod registry;
mod users;

pub(crate) use graphql::GraphqlSchemaCache;
pub(crate) use health::HEALTH_PATH;
pub(crate) use registry::{EndpointFamily, registered};

pub use app::router;
pub use auth::{DEV_PROVIDER, PASSWORD_PROVIDER, dev_login_path, oidc_callback_path};
pub use data::{ProjectQuery, ProjectReads};

#[cfg(feature = "testing")]
pub use data::frame_mutation;
