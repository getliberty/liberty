//! Who a management call acts as (`identity`), the proofs a call context is
//! built from (`credential`), and single-request credential + membership
//! resolution (`resolve`, task MF2).
//! - `console`: user-only cookie authentication.
//! - `content`: direct project content identity.
//! - `project_caller`: a data-plane identity as a one-project caller (the
//!   HTTP adapter of Sanity's management routes).

mod console;
mod content;
mod credential;
mod identity;
mod project_caller;
mod resolve;
mod store_adapter;

pub use console::ConsoleAuth;
pub use content::ProjectIdentity;
#[cfg(feature = "local-cli")]
pub use credential::LocalCli;
pub use credential::{Authenticated, Presented};
pub use identity::Principal;
pub(crate) use identity::actor_kind;
pub use project_caller::ProjectCallerError;
pub use resolve::{CredentialSource, PrincipalResolver, ResolveError, ResolvedCaller};
pub use store_adapter::{StoreCredentialSource, StoreMembershipSource};
