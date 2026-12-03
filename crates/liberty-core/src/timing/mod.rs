//! Timing: `timestamp`, a transaction's instant ([`Timestamp`]) and its
//! wire spellings; `rfc3339`, the control-plane spelling of any instant;
//! `clock`, the wall-clock port ([`Clock`]); `backoff`, the one retry-delay
//! policy ([`Backoff`]).

mod backoff;
mod clock;
mod rfc3339;
mod timestamp;

pub use backoff::{Backoff, Jitter, JitterSource, Retry, ThreadRandom};
pub use clock::{Clock, ClockError};
pub use rfc3339::{Rfc3339Error, rfc3339};
pub use timestamp::{Timestamp, TimestampOutOfRange, TimestampParseError};
