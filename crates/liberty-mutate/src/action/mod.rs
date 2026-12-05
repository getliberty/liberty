//! Document actions (`POST /data/actions`, WP §5.3): publish, unpublish,
//! edit, create, delete, discard, replace and the version actions, each
//! expanded into the plain mutations the transaction engine executes. The
//! expanded list is what the transaction records and what listeners show.
//!
//! [`action_families`] gives the families a request touches (the store
//! locks them before reading); [`expand_actions`] reads what the actions
//! look at through an [`ActionSource`] and returns the mutations, or the
//! first failing action with its index. Pure: no I/O beyond the port.
//!
//! Cost: O(actions + documents touched); see [`expand_actions`].
//!
//! # Modules
//!
//! - `model`: the typed actions and the two-spellings rule.
//! - `error`: why an action failed, with its index.
//! - `family`: document families, the lock set and the id rules.
//! - `view`: the documents as the request sees them, and the read port.
//! - `expand`: the entry point and one function per behaviour.
//! - `expansion`: the result, mutations mapped back to their actions.
//! - `body`: bodies copied, marked or strengthened.

mod body;
mod error;
mod expand;
mod expansion;
mod family;
mod model;
mod view;

pub(crate) use body::strengthen;
pub use error::{ActionError, ActionErrorKind, ExpectedId, IdField, StoredFault};
pub use expand::expand_actions;
pub use expansion::Expansion;
pub use family::{DocumentFamily, action_families};
pub use model::{Action, IfExists, VersionAction, VersionCreate};
pub use view::ActionSource;
