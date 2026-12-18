//! Probes that write documents: mutations, document actions, versions,
//! variants and releases.
//!
//! - `mutate`: `/data/mutate` (patches on missing documents, results, conflicts).
//! - `actions`: `/data/actions` document actions.
//! - `versions`: the `version.*` actions and versions written through mutate.
//! - `variants`: variant definitions and variant documents (OQ-33).
//! - `releases`: the release lifecycle and its limits.

pub(super) mod actions;
pub(super) mod mutate;
pub(super) mod releases;
pub(super) mod variants;
pub(super) mod versions;
