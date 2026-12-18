//! `dependencies`: the allowed internal edges, I/O-free crates, gated
//! features, and workspace inheritance of dependencies and lints.
//! - `rule`: the `Dependencies` rule over the model's cargo metadata;
//! - `allowed`: the allowed-deps table of the root manifest;
//! - `edges`: edges between members, the testkit, and the I/O-free crates;
//! - `gated`: test-only and migration features of members;
//! - `manifest`: workspace-inherited dependencies and lints;
//! - `fixture`: throwaway workspaces for the tests.

mod allowed;
mod edges;
#[cfg(test)]
mod fixture;
mod gated;
mod manifest;
mod rule;

pub(crate) use rule::Dependencies;
