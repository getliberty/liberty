//! Single-use login `sid` exchange ([`SidExchange`]) and post-login redirect
//! builder ([`LoginRedirect`]) shared by password login and [`DevLogin`].
//!
//! # Modules
//!
//! - `store`: bounded single-use `sid` table ([`SidExchange`], [`SessionId`]).
//! - `redirect`: validated post-login redirect targets ([`LoginRedirect`])
//!   for Studio (`#sid=`, its origin a `liberty_core::Origin`) and Sanity
//!   CLI (`?url=`).
//!
//! [`DevLogin`]: crate::DevLogin

mod redirect;
mod store;

pub use redirect::{LoginRedirect, RedirectError};
pub use store::{DEFAULT_MAX_PENDING_SIDS, SessionId, SidExchange, SidExchangeError};
