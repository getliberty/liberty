//! The sans-IO core: subscribers, their index and delivery, driven by the
//! tailer shell (`tail`) one input at a time.
//!
//! - `dataset`: `DatasetCore`, one dataset's subscribers and position.
//! - `index`: which filter groups a changed document may concern.
//! - `matching`: a filter's events of one transaction (live and resume).
//! - `delivery`: a queued matched transaction and the byte budgets.
//! - `slots`: reusable keyed slots.
//! - `subscriber`: one subscription’s bounded live queue and terminal reason.

pub(crate) mod dataset;
pub(crate) mod delivery;
mod index;
pub(crate) mod matching;
pub(crate) mod slots;
pub(crate) mod subscriber;
