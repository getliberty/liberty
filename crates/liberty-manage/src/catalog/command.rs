//! The typed side of a catalog row: a command's input type, its output and
//! its target. `commands!` (`table.rs`) implements [`Command`] for every
//! row, so the row stays the one home of the command's facts.

use schemars::JsonSchema;
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::catalog::entry::CatalogEntry;
use crate::tenancy::Target;

/// A management command: its input is the implementing type.
pub trait Command: DeserializeOwned + JsonSchema + Send + Sync + 'static {
    /// What the command answers.
    type Output: Serialize + JsonSchema + Send;
    /// Its catalog row.
    const ENTRY: CatalogEntry;
    /// What this invocation acts on.
    fn target(&self) -> Target;
}

/// The output of a command whose task has not landed: no value of it
/// exists, so such a command can never answer. The owning task replaces it
/// in the command's catalog row.
#[derive(Debug, Clone, Copy, Serialize, JsonSchema)]
pub enum NotImplemented {}
