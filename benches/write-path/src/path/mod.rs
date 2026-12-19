//! The two candidate write paths, behind one cluster interface (WPD §12
//! "switching cost"): D* (`dstar`, `sequencer`) and A (`lease`,
//! `single_writer`), sharing the planning step and the tailer.

mod batch;
mod cluster;
mod dstar;
mod lease;
mod outcome;
pub(crate) mod plan;
pub(crate) mod sequencer;
mod single_writer;
mod tailer;

pub(crate) use cluster::{Cluster, ClusterSpec};
pub(crate) use dstar::DStarWriter;
pub(crate) use outcome::{CommitOutcome, DbCode};
pub(crate) use sequencer::Sequencing;
pub(crate) use tailer::TailHealth;
