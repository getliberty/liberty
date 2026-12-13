//! [`LifetimeFlags`]: how long a connection, its request bodies and its
//! responses may take, and when it is retired (`serve`'s flags, flattened
//! into [`ServeConfig`](super::ServeConfig)). Each defaults to
//! `HttpLimits::DEFAULT`, the one home of the values.

use std::num::{NonZeroU32, NonZeroU64};
use std::str::FromStr;
use std::time::Duration;

use clap::Args;
use liberty_core::{BodyReadDeadline, HttpLimits, Limits, MinDataRate, MinResponseRate};

/// The default bounds.
const DEFAULT: HttpLimits = Limits::DEFAULT.http;

/// The default minimum response rate (checked at compile time to be on).
const DEFAULT_RATE: MinDataRate = match DEFAULT.min_response_rate {
    MinResponseRate::Enforced(rate) => rate,
    MinResponseRate::Disabled => panic!("the default minimum response rate is enforced"),
};

/// The connection-lifetime flags of `liberty serve`.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub(crate) struct LifetimeFlags {
    /// Time a new connection has to show its protocol, and an HTTP/1 client
    /// to send each request head; also closes idle HTTP/1 keep-alive
    /// connections. Default: [`HttpLimits::header_read_timeout`].
    #[arg(long, env = "LIBERTY_HEADER_READ_TIMEOUT_MS")]
    pub(crate) header_read_timeout_ms: Option<u64>,
    /// Time a connection may stay open with no request in progress.
    /// Default: [`HttpLimits::connection_idle_timeout`].
    #[arg(long, env = "LIBERTY_CONNECTION_IDLE_TIMEOUT_MS")]
    pub(crate) connection_idle_timeout_ms: Option<u64>,
    /// Time after which a connection is retired: HTTP/1 closes after its
    /// current response, HTTP/2 sends GOAWAY and closes the shutdown grace
    /// after its last response body ended (at least 1).
    /// Default: [`HttpLimits::max_connection_age`].
    #[arg(long, env = "LIBERTY_MAX_CONNECTION_AGE_MS")]
    pub(crate) max_connection_age_ms: Option<NonZeroU64>,
    /// Requests after which a connection is retired like at its maximum
    /// age (at least 1). Default: [`HttpLimits::max_requests_per_connection`].
    #[arg(long, env = "LIBERTY_MAX_REQUESTS_PER_CONNECTION")]
    pub(crate) max_requests_per_connection: Option<NonZeroU32>,
    /// Time a request body has before its first byte counts (400 once its
    /// deadline passes). Default: [`BodyReadDeadline::base`].
    #[arg(long, env = "LIBERTY_BODY_READ_TIMEOUT_MS")]
    pub(crate) body_read_timeout_ms: Option<u64>,
    /// Time each MiB of a request body that arrives adds to its deadline.
    /// Default: [`BodyReadDeadline::per_mib`].
    #[arg(long, env = "LIBERTY_BODY_READ_MS_PER_MIB")]
    pub(crate) body_read_ms_per_mib: Option<u64>,
    /// Time a response may wait for its client to take more of it (a
    /// client that stops reading) before its connection is dropped; longer
    /// than the listener heartbeat. Default:
    /// [`HttpLimits::response_write_stall`].
    #[arg(long, env = "LIBERTY_RESPONSE_WRITE_STALL_MS")]
    pub(crate) response_write_stall_ms: Option<u64>,
    /// The slowest a client may take response data that waits for it, on
    /// average, once the grace is over (a slower one loses that response),
    /// or `off`. Default: [`HttpLimits::min_response_rate`].
    #[arg(long, env = "LIBERTY_MIN_RESPONSE_BYTES_PER_SEC")]
    pub(crate) min_response_bytes_per_sec: Option<RateFlag>,
    /// How long response data may wait before the minimum rate counts;
    /// refused with the rate `off`. Default: [`MinDataRate::grace`].
    #[arg(long, env = "LIBERTY_MIN_RESPONSE_RATE_GRACE_MS")]
    pub(crate) min_response_rate_grace_ms: Option<u64>,
    /// Time open connections have to finish after SIGINT or SIGTERM, and a
    /// retired HTTP/2 connection after its last response body ended.
    /// Default: [`HttpLimits::shutdown_grace`].
    #[arg(long, env = "LIBERTY_SHUTDOWN_GRACE_MS")]
    pub(crate) shutdown_grace_ms: Option<u64>,
}

/// `--min-response-bytes-per-sec`: a rate above zero, or `off`. Zero is
/// refused, so the rule is never turned off by accident.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RateFlag {
    Off,
    BytesPerSecond(NonZeroU64),
}

impl FromStr for RateFlag {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        if text == "off" {
            return Ok(Self::Off);
        }
        let rate = text
            .parse::<u64>()
            .map_err(|error| format!("{text:?} is not a byte count or `off`: {error}"))?;
        NonZeroU64::new(rate)
            .map(Self::BytesPerSecond)
            .ok_or_else(|| {
                "0 would turn the minimum response rate off: pass `off` to do that".to_owned()
            })
    }
}

/// `--min-response-rate-grace-ms` was given with the rate `off`: it would
/// be ignored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct GraceWithoutRate;

impl std::fmt::Display for GraceWithoutRate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(
            "LIBERTY_MIN_RESPONSE_RATE_GRACE_MS is set but LIBERTY_MIN_RESPONSE_BYTES_PER_SEC \
             is `off`: there is no rate for the grace to delay; unset one of them",
        )
    }
}

impl std::error::Error for GraceWithoutRate {}

impl LifetimeFlags {
    /// `limits` with these flags applied.
    pub(crate) fn apply(&self, limits: &HttpLimits) -> Result<HttpLimits, GraceWithoutRate> {
        Ok(HttpLimits {
            header_read_timeout: millis_or(
                self.header_read_timeout_ms,
                DEFAULT.header_read_timeout,
            ),
            connection_idle_timeout: millis_or(
                self.connection_idle_timeout_ms,
                DEFAULT.connection_idle_timeout,
            ),
            max_connection_age: millis_or(
                self.max_connection_age_ms.map(NonZeroU64::get),
                DEFAULT.max_connection_age,
            ),
            max_requests_per_connection: self
                .max_requests_per_connection
                .unwrap_or(DEFAULT.max_requests_per_connection),
            body_read: BodyReadDeadline {
                base: millis_or(self.body_read_timeout_ms, DEFAULT.body_read.base),
                per_mib: millis_or(self.body_read_ms_per_mib, DEFAULT.body_read.per_mib),
            },
            response_write_stall: millis_or(
                self.response_write_stall_ms,
                DEFAULT.response_write_stall,
            ),
            min_response_rate: self.min_response_rate()?,
            shutdown_grace: millis_or(self.shutdown_grace_ms, DEFAULT.shutdown_grace),
            ..*limits
        })
    }

    /// The rate and its grace from the flags, each else its default.
    fn min_response_rate(&self) -> Result<MinResponseRate, GraceWithoutRate> {
        let bytes_per_second = match self.min_response_bytes_per_sec {
            Some(RateFlag::Off) if self.min_response_rate_grace_ms.is_some() => {
                return Err(GraceWithoutRate);
            }
            Some(RateFlag::Off) => return Ok(MinResponseRate::Disabled),
            Some(RateFlag::BytesPerSecond(rate)) => rate,
            None => DEFAULT_RATE.bytes_per_second,
        };
        Ok(MinResponseRate::Enforced(MinDataRate {
            bytes_per_second,
            grace: millis_or(self.min_response_rate_grace_ms, DEFAULT_RATE.grace),
        }))
    }
}

/// A flag in milliseconds, else its default.
pub(crate) fn millis_or(ms: Option<u64>, default: Duration) -> Duration {
    ms.map_or(default, Duration::from_millis)
}
