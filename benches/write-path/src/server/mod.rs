//! The dedicated bench servers (`definition`: `bench.toml`; `platform`
//! over `compose`, the container, and `native`, the host cluster), the
//! conditions of a run, the quiet-machine gate and the storage gate.

mod compose;
mod conditions;
mod data_dir;
mod definition;
mod fsync;
mod native;
mod platform;
mod process;
mod quiet;

pub(crate) use conditions::{preflight, storage_after};
pub(crate) use definition::BenchServer;
pub(crate) use platform::Platform;
pub(crate) use quiet::{Phase, QuietRun, Verdict, require_quiet};
