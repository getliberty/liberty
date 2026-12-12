//! Delivery lag (plan 2026-12-04-observability §2, OBS-9): the seconds
//! from a transaction's commit to the moment something it caused is
//! delivered. Listener events record it on `liberty.listen.delivery_lag`
//! (`routes::data::listen::stream`), webhook messages on
//! `liberty.webhook.delivery.lag` (the server's delivery worker): one
//! rule for both.

use liberty_core::Timestamp;
use liberty_core::telemetry::Histogram;
use time::OffsetDateTime;

use super::Recorder;

/// Records on `histogram` the seconds from `committed_at` to now (this
/// node's clock). A commit time ahead of the clock (the database's clock
/// and this node's disagree) records 0, never a negative lag. One clock
/// read; never allocates.
pub fn record_delivery_lag(recorder: &dyn Recorder, histogram: Histogram, committed_at: Timestamp) {
    let seconds = seconds_between(committed_at, OffsetDateTime::now_utc());
    recorder.record(histogram, seconds, &[]);
}

/// The seconds from `committed_at` to `now`, at least 0.
fn seconds_between(committed_at: Timestamp, now: OffsetDateTime) -> f64 {
    (now - committed_at.to_offset_date_time())
        .as_seconds_f64()
        .max(0.0)
}

#[cfg(test)]
mod tests {
    use liberty_core::Timestamp;
    use time::OffsetDateTime;

    use super::seconds_between;

    #[test]
    fn lag_is_the_seconds_since_the_commit_and_never_negative() {
        let committed = Timestamp::from_micros(1_000_000).unwrap();
        let later = OffsetDateTime::from_unix_timestamp_nanos(3_500_000_000).unwrap();
        assert!((seconds_between(committed, later) - 2.5).abs() < 1e-9);
        let earlier = OffsetDateTime::from_unix_timestamp(0).unwrap();
        assert_eq!(seconds_between(committed, earlier), 0.0);
    }
}
