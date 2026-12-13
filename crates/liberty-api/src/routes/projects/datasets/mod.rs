//! Datasets: listings (`listing`), and the writes (`writes`) that run the
//! management commands, with their wire answers (`answers`).

mod answers;
mod listing;
mod writes;

pub(super) use listing::{aliases_route, of_host_route, of_project_route};
pub(super) use writes::{DATASET_COMMANDS, dataset_route};
