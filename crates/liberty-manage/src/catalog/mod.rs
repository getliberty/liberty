//! The command catalog: the row type (`entry`) and what authorizes a row
//! (`requirement`), the per-family HTTP facts (`family`), the typed
//! `Command` trait (`command`), the table itself (`table`) and the macros
//! that generate code from its rows (`generate`).

#[macro_use]
mod generate;

mod command;
mod entry;
mod family;
mod requirement;
mod table;
mod typed_inputs;

pub use command::{Command, NotImplemented};
pub use entry::{CatalogEntry, CommandName, Effect, Exposure, FrontEnd, TargetLevel};
pub use family::{ApiFamily, HostRoute};
pub use requirement::Requirement;
pub use table::catalog;
