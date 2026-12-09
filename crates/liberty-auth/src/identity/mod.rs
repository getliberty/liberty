//! Who a request acts as: [`Identity`] (role tier, explicit roles and
//! optional [`User`]) and its typed [`AuthPrincipal`] (`user`).

mod request;
mod user;

pub use request::Identity;
pub use user::{AuthPrincipal, User};
