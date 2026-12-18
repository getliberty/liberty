//! The shape of one probe: a named, ordered list of steps, written in the
//! fixture's placeholder form (`<projectId>`, `<dataset>`, `<rev:1>`, …) so
//! the table, the request half of a fixture and the rendered request share
//! one vocabulary. A step is a request to the hosted API or a run of the
//! pinned Sanity CLI.
//!
//! - `step`: a probe, its scratch dataset, its steps and their phases.
//! - `http`: an HTTP step (host, method, upload, binding) and its builders.
//! - `cli`: a CLI step (the `sanity` arguments, the archive it keeps).

mod cli;
mod http;
mod step;

pub(crate) use cli::Cli;
pub(crate) use http::{
    Binding, ByReference, Host, Http, ListenTrigger, Method, RequestBody, Upload, UploadRoot,
};
pub(crate) use step::{Action, Gate, Phase, Probe, Scratch, Step};
