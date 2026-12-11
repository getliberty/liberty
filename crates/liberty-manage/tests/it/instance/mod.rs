//! Instance administration through the service pipeline over a real store:
//! the first administrator (`bootstrap`), audit retention (`prune`) and
//! revoking an administrator (`revoke_admin`).

mod bootstrap;
mod directory;
mod metrics;
mod prune;
mod revoke_admin;
