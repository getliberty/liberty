//! D*'s node-local sequencer and sweeper (WPD §6), modeling the store's
//! `log::sequencer`.
//!
//! - `actor`: [`Sequencer`], [`SequencerHealth`], [`Sequencing`], and the
//!   cycle/sweeper tasks.
//! - `call`: SQL calls (`sequence_led`, `publish_sequenced`, `notify`,
//!   `sweep_pending_flush`, `reclaim_pending`).

mod actor;
mod call;

pub(crate) use actor::{CHANNEL, Sequencer, SequencerHealth, Sequencing};
