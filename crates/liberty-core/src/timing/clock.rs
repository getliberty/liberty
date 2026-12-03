//! [`Clock`]: the wall-clock port, and [`ClockError`], the one way a reading
//! can fail. Core reads no clock (its `.clippy.toml`): the adapter that
//! reads the system's is `liberty_store::SystemClock`; a test passes a
//! closure `Fn() -> OffsetDateTime`.

use time::OffsetDateTime;

use super::{Timestamp, TimestampOutOfRange};

/// The wall clock: credential expiry, scheduled publishing, document and
/// comment times, GROQ's `now()` read it through this port.
pub trait Clock: Send + Sync {
    /// The current instant, in UTC.
    fn now(&self) -> OffsetDateTime;

    /// The current instant as a [`Timestamp`] (microseconds).
    ///
    /// # Errors
    /// [`ClockError::OutOfRange`] when the clock reads an instant outside
    /// the years 0000..=9999.
    fn timestamp(&self) -> Result<Timestamp, ClockError> {
        Ok(Timestamp::try_from(self.now())?)
    }
}

impl<F: Fn() -> OffsetDateTime + Send + Sync> Clock for F {
    fn now(&self) -> OffsetDateTime {
        self()
    }
}

/// The wall clock read an instant no timestamp can hold: the host's clock
/// is wrong. Never a client's fault (500).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ClockError {
    /// Outside the years 0000..=9999.
    #[error("the wall clock reads an instant no timestamp can hold ({0}); check the host's clock")]
    OutOfRange(#[from] TimestampOutOfRange),
}

#[cfg(test)]
mod tests {
    use time::{Date, Month, OffsetDateTime, UtcOffset};

    use super::{Clock, ClockError};
    use crate::Timestamp;

    #[test]
    fn a_closure_is_a_clock_and_its_timestamp_keeps_microseconds() {
        let at = OffsetDateTime::from_unix_timestamp_nanos(1_796_288_645_678_901_999).unwrap();
        let clock = move || at;
        assert_eq!(clock.now(), at);
        assert_eq!(
            clock.timestamp(),
            Ok(Timestamp::from_micros(1_796_288_645_678_901).unwrap())
        );
    }

    /// 9999-12-31T23:00:00-05:00 is past year 9999 in UTC.
    #[test]
    fn a_reading_past_year_9999_is_a_clock_error() {
        let local = Date::from_calendar_date(9999, Month::December, 31)
            .unwrap()
            .with_hms(23, 0, 0)
            .unwrap()
            .assume_offset(UtcOffset::from_hms(-5, 0, 0).unwrap());
        let clock = move || local;
        assert!(matches!(clock.timestamp(), Err(ClockError::OutOfRange(_))));
    }
}
