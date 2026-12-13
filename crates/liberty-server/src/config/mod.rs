//! `serve`'s configuration: typed flags per concern, each with its
//! `LIBERTY_*` variable (or its standard `OTEL_*` one, `telemetry`). Long unit-test modules sit in `<module>/tests.rs`.
//!
//! # Modules
//!
//! - `serve`: [`ServeConfig`], the flags of `liberty serve`, and the
//!   `AppState` they describe.
//! - `assets`: the asset storage flags (blob store, public CDN URL).
//! - `bootstrap`: the dev identity (token, login, secret).
//! - `cors`: the CORS flags and the policy they build.
//! - `keys`: the key file that seals webhook secrets, and the management
//!   service every front end that seals builds with it.
//! - `lifetime`: the connection-lifetime flags.
//! - `memory`: the memory budget flags and the budgets `serve` runs with,
//!   sized from the host.
//! - `connections`: the connection cap against the file-descriptor limit.
//! - `telemetry`: the OTLP export flags (endpoint, headers, service name).
//! - `tls`: the TLS certificate flags and the transport they configure.

mod assets;
mod bootstrap;
mod connections;
mod cors;
mod keys;
mod lifetime;
mod memory;
mod serve;
mod telemetry;
mod tls;

pub(crate) use assets::{AssetStorage, AssetStorageFlags, ConnectedAssets};
pub(crate) use bootstrap::{DevSetup, print_login_secret};
pub(crate) use connections::{FileLimit, ProxyConfig, connection_cap};
pub(crate) use keys::KeyFlags;
pub(crate) use lifetime::millis_or;
pub(crate) use memory::Budgets;
pub(crate) use serve::{ServeConfig, identity::public_keys};
pub(crate) use telemetry::{
    HistoryFlags, HistorySource, OtlpExport, RemoteSampled, RootSampling, Signal, TelemetryFlags,
    TraceSampling,
};
