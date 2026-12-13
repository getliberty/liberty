//! The auth endpoint family: its table and one module per endpoint.
//! - `oidc`: linked Studio browser sign-in.
//! - `redirect`: where every login may send its session.

mod endpoints;
mod login;
mod oidc;
mod password;
mod providers;
mod redirect;
mod session;

pub(crate) use endpoints::ENDPOINTS;
pub use login::{DEV_PROVIDER, dev_login_path};
pub use oidc::oidc_callback_path;
pub use password::PASSWORD_PROVIDER;
