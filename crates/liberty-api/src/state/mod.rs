//! Shared application state, and [`AppStateBuilder`], the one place that
//! builds it (the server and `liberty-testkit` both call
//! [`AppState::builder`], so a new field gets its default here once).
//!
//! # Modules
//!
//! - `app_state`: [`AppState`], what every handler shares.
//! - `builder`: [`AppStateBuilder`] and its defaults.
//! - `rules`: the cross-field rules `build` checks, and [`AppStateError`].

mod app_state;
mod builder;
mod password_login;
mod rules;
#[cfg(test)]
mod tests;

pub use app_state::{AppState, AssetServing, AssetUploads};
pub use builder::AppStateBuilder;
pub(crate) use builder::partitioned;
pub use password_login::{PasswordLogin, PasswordLoginError};
pub use rules::AppStateError;
pub(crate) use rules::check_request_timeout;
