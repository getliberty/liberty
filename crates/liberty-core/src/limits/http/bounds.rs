//! Bounds on HTTP requests, per-user settings and the server: what one
//! request and one connection may hold of the server (security audit
//! 2026-12-03, SEC-2). [`RequestLimits`] and [`SettingsLimits`] default in
//! [`Limits::DEFAULT`](crate::Limits::DEFAULT); [`HttpLimits`] has its own
//! [`HttpLimits::DEFAULT`].

use std::num::{NonZeroU32, NonZeroU64};
use std::time::Duration;

use super::data_rate::{BodyReadDeadline, MinDataRate, MinResponseRate};
use crate::limits::RequestLimits;

/// Server-level resource bounds, applied once in the API router and the
/// connection loop: a request or connection that exceeds one gets a typed
/// error or is closed, never unbounded queueing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HttpLimits {
    /// Requests the server works on at once (until their response head is
    /// ready; open listener streams count against `max_listeners`
    /// instead); more are shed with a 503 instead of queueing.
    pub max_concurrent_requests: usize,
    /// Listener streams (listen, live events) open at once, each holding
    /// a slot for its whole lifetime and releasing it when the client
    /// disconnects; more are refused with the same 503 as the request cap.
    pub max_listeners: usize,
    /// `/data/export` streams open at once, each holding one pooled
    /// connection (its snapshot) from its first page to its last; more are
    /// refused with a 503 before any body. Carved out of the pool beside
    /// the query slots and the reserve, never out of either
    /// (`liberty_api::PoolPartition`).
    pub max_concurrent_exports: usize,
    /// `/data/export` streams one client address may hold at once (IPv6 by
    /// its /64); more are refused with a 503 before any body, so one peer's
    /// slow exports cannot hold every export slot. At least 1 when exports
    /// are enabled (`max_concurrent_exports > 0`), and at most
    /// `max_concurrent_exports`.
    pub max_exports_per_peer: usize,
    /// Wall-clock limit of one request until its response head (the
    /// `QUERY_TIMEOUT`), waiting for a query slot and reading a buffered
    /// body included; evaluation stops at the same instant. On upload
    /// routes only (`BodyLimit::Upload`) it grows by the
    /// [`BodyReadDeadline::per_mib`] allowance of the body bytes received
    /// (saturating), so an upload up to its cap (2 GiB for files) that
    /// streams at that rate or faster is not cut off; the body deadline
    /// still stops a trickled one. Every other route keeps it fixed.
    pub request_timeout: Duration,
    /// Interval of the `:` keep-alive comment on listener streams
    /// (every 15 s).
    pub keep_alive: Duration,
    /// TCP connections open at once. At the cap the server stops accepting
    /// (new connections wait in the kernel backlog) until one closes. Must
    /// be above `max_listeners + max_concurrent_requests`, so every slot
    /// stays reachable over HTTP/1. `liberty serve` lowers this default to
    /// what its file-descriptor limit allows (`RLIMIT_NOFILE`, raised to
    /// the hard limit at start, minus the database pool and a reserve) and
    /// refuses an explicit value above that, so the cap, not `EMFILE`, is
    /// what stops accepting.
    pub max_connections: usize,
    /// TCP connections one client address may hold at once (IPv6 by its
    /// /64); the accept loop closes more at once, so one host cannot fill
    /// `max_connections` and stop the server accepting anyone. The address
    /// is the TCP peer; a trusted reverse proxy's connections share their
    /// own cap instead ([`Self::direct_connection_reserve`]). At least 1.
    pub max_connections_per_peer: usize,
    /// TCP connections one network may hold at once: an IPv6 /48 (65,536
    /// /64s, one site's usual allocation) or an IPv4 /24, so many cheap
    /// addresses of one network cannot fill `max_connections` either.
    /// At least `max_connections_per_peer`. The last
    /// [`Self::light_peer_reserve`] connections are kept for light peers.
    pub max_connections_per_network: usize,
    /// Store-slot requests (`liberty-api` `admission::store_slot`) one
    /// client address may hold or wait for at once; more are shed with
    /// 503 at once, so one client's burst queues at most this many ahead
    /// of everyone else's requests. Within one address the wait stays
    /// first in, first out. At least 1.
    pub max_store_slot_requests_per_peer: usize,
    /// Connections of `max_connections` that trusted reverse proxies may
    /// not take: kept for direct peers (health probes, operators), which
    /// each stay under `max_connections_per_peer`. The proxies together
    /// hold at most `max_connections` minus this. Unused without trusted
    /// proxies; with them, `liberty serve` requires it to be at least 1
    /// and below `max_connections`.
    pub direct_connection_reserve: usize,
    /// Bytes buffered request text (a body read whole, a query string) and
    /// the values parsed from it may hold at once, process-wide; a request
    /// that would pass it, or its address's
    /// [`body_memory_per_client`](Self::body_memory_per_client), is
    /// answered 503 before more of its text is kept. `liberty serve`
    /// derives it from the host's memory (`MemoryPlan`).
    pub body_memory: usize,
    /// Bytes of `body_memory` one client address may hold: at least the
    /// largest request once parsed ([`Self::body_memory_for`]), or the
    /// largest bodies are always refused, and at most `body_memory`
    /// ([`Self::body_share`] sizes it; `Limits::check` refuses others).
    pub body_memory_per_client: usize,
    /// How long a new connection may take to show its protocol (an HTTP/1
    /// request line or the HTTP/2 preface), and an HTTP/1 client to send
    /// each request head, counted from when the connection is ready for
    /// one: it also closes an idle HTTP/1 keep-alive connection (slowloris).
    pub header_read_timeout: Duration,
    /// How long a connection may stay open with no request in progress
    /// (HTTP/2 included, which `header_read_timeout` does not cover after
    /// the preface); then it is shut down gracefully. Open listener streams
    /// are requests in progress.
    pub connection_idle_timeout: Duration,
    /// When an HTTP/2 connection is idle for this long, the server sends a
    /// PING.
    pub http2_keep_alive_interval: Duration,
    /// An HTTP/2 connection whose peer does not answer a PING within this
    /// is closed (a dead peer).
    pub http2_keep_alive_timeout: Duration,
    /// A connection whose response has waited this long for the client to
    /// take its next bytes (a client that never reads, or never opens its
    /// HTTP/2 flow-control window) is dropped. A listener's heartbeats
    /// count as taken once the connection accepts them.
    pub response_write_stall: Duration,
    /// The slowest a client may take response data while some is waiting
    /// for it (Kestrel's `MinResponseDataRate`); a slower one loses its
    /// response (its HTTP/2 stream is reset, an HTTP/1 connection closed).
    /// Not measured while a response waits on its own data (a listener
    /// between events).
    pub min_response_rate: MinResponseRate,
    /// The slowest a client may take a query result whole, in bytes per
    /// second: a result's bytes must all be sent by
    /// [`HttpLimits::result_deadline`] after its request began, or its
    /// connection is dropped, which frees the result memory they hold
    /// (SEC-1). It binds a reader that keeps taking just enough for
    /// `min_response_rate` and `response_write_stall`, which would hold a
    /// large result for days.
    pub min_result_rate: NonZeroU64,
    /// The longest a connection is kept before it is retired, without
    /// cutting a healthy response. Its listener streams end at an event
    /// boundary (clients reconnect). HTTP/1 closes after its current
    /// response (with `Connection: close` when retirement comes before the
    /// response head); HTTP/2 sends GOAWAY, lets its finite response bodies
    /// run on (each under the stall and rate rules, so it ends or is
    /// ended) and is closed once none has been open for `shutdown_grace`.
    /// Bounds what one connection can pin in hyper's send buffers: small
    /// responses a client never takes (review R5 rounds 4 and 5).
    pub max_connection_age: Duration,
    /// Requests one connection may begin; then it is retired as at
    /// `max_connection_age`.
    pub max_requests_per_connection: NonZeroU32,
    /// How long a request body may take to arrive in full; a late body is
    /// answered 400.
    pub body_read: BodyReadDeadline,
    /// HTTP/2 streams (requests) open at once on one connection.
    pub http2_max_concurrent_streams: u32,
    /// Bytes of one HTTP/2 header list (decoded).
    pub http2_max_header_list_bytes: u32,
    /// Bytes of an HTTP/1 connection's read buffer, which bounds one
    /// request head (hyper's `max_buf_size`; at least
    /// [`Self::MIN_HTTP1_BUFFER_BYTES`]).
    pub http1_max_buf_bytes: usize,
    /// After a shutdown signal, how long open connections may take to
    /// finish (a listener stream never does); then they are closed. Also
    /// how long a retired HTTP/2 connection stays open after its last
    /// response body ended.
    pub shutdown_grace: Duration,
}

impl HttpLimits {
    /// The smallest HTTP/1 read buffer hyper accepts (it panics below).
    pub const MIN_HTTP1_BUFFER_BYTES: usize = 8192;

    /// Of `max_connections`, the share kept for light peers: the last
    /// `max_connections / LIGHT_PEER_RESERVE_DIVISOR` connections go only
    /// to an address that holds fewer than [`Self::LIGHT_PEER_CONNECTIONS`],
    /// so addresses that each hold many cannot stop the accept loop for a
    /// browser or a probe.
    pub const LIGHT_PEER_RESERVE_DIVISOR: usize = 16;

    /// An address holding fewer connections than this is light: a
    /// browser opens at most six per host over HTTP/1, one over HTTP/2.
    pub const LIGHT_PEER_CONNECTIONS: usize = 8;

    /// The connections of `max_connections` only light peers may take
    /// ([`Self::LIGHT_PEER_RESERVE_DIVISOR`]).
    pub const fn light_peer_reserve(&self) -> usize {
        self.max_connections / Self::LIGHT_PEER_RESERVE_DIVISOR
    }

    /// The longest request head, and so query string, a request can send:
    /// the larger of the HTTP/1 read buffer and the HTTP/2 header list.
    pub const fn largest_request_head(&self) -> usize {
        larger(
            self.http1_max_buf_bytes,
            self.http2_max_header_list_bytes as usize,
        )
    }

    /// How long after its request began a query result of `bytes` may
    /// take to be sent whole: `request_timeout`, plus `bytes` at
    /// `min_result_rate` (saturating; [`MinDataRate::deadline`] of
    /// [`result_rate`](Self::result_rate)).
    pub fn result_deadline(&self, bytes: u64) -> Duration {
        self.result_rate().deadline(bytes)
    }

    /// The rate a result is read at, at least: `min_result_rate` after a
    /// grace of `request_timeout`. An export snapshot is held to it too.
    pub const fn result_rate(&self) -> MinDataRate {
        MinDataRate {
            bytes_per_second: self.min_result_rate,
            grace: self.request_timeout,
        }
    }

    /// The defaults (`Limits::DEFAULT.http`).
    pub const DEFAULT: Self = Self {
        max_concurrent_requests: 1024,
        max_listeners: 10_000,
        max_concurrent_exports: 4,
        max_exports_per_peer: 1,
        request_timeout: Duration::from_secs(60),
        keep_alive: Duration::from_secs(15),
        max_connections: 12_288,
        // As many as the request cap: a proxy in front can still use every
        // request slot, while one host takes at most a twelfth.
        max_connections_per_peer: 1024,
        // Two hosts' caps: six networks (or one /48 and its neighbours)
        // fill the shared connections, never the light peers' reserve.
        max_connections_per_network: 2048,
        // Sixteen times the default store slots (4): a Studio's boot burst
        // fits, a scraper's thousand doc fetches do not queue ahead.
        max_store_slot_requests_per_peer: 64,
        // One direct host's whole cap: probes and an operator's tools
        // still connect while proxies hold the rest.
        direct_connection_reserve: 1024,
        // The ceiling `MemoryPlan` derives below: a large host's pool.
        body_memory: 4 << 30,
        // An eighth of the pool, raised to the largest default request.
        body_memory_per_client: Self::body_share(
            4 << 30,
            RequestLimits::DEFAULT.largest_body_bytes() + larger(HTTP1_BUF, HTTP2_HEADERS as usize),
        ),
        header_read_timeout: Duration::from_secs(10),
        // nginx's `keepalive_timeout` is 75 s; a minute keeps a Studio's
        // connection between edits without holding idle ones for long.
        connection_idle_timeout: Duration::from_secs(60),
        // hyper's own keep-alive timeout default is 20 s.
        http2_keep_alive_interval: Duration::from_secs(20),
        http2_keep_alive_timeout: Duration::from_secs(20),
        // Twice the listener heartbeat (15 s): a healthy client takes at
        // least a heartbeat in that time.
        response_write_stall: Duration::from_secs(30),
        // Kestrel's defaults: 240 B/s after a 5 s grace.
        min_response_rate: MinResponseRate::Enforced(MinDataRate {
            bytes_per_second: NonZeroU64::new(240).unwrap(),
            grace: Duration::from_secs(5),
        }),
        // 64 KiB/s (about 0.5 Mbit/s): a 128 MiB result has about 34
        // minutes past the request timeout.
        min_result_rate: NonZeroU64::new(64 << 10).unwrap(),
        // nginx's `keepalive_time` (1 h) and `keepalive_requests` (1000):
        // https://nginx.org/en/docs/http/ngx_http_core_module.html#keepalive_time
        max_connection_age: Duration::from_hours(1),
        max_requests_per_connection: NonZeroU32::new(1000).unwrap(),
        // 8 s per MiB is 128 KiB/s (about 1 Mbit/s), a slow uplink.
        body_read: BodyReadDeadline {
            base: Duration::from_secs(15),
            per_mib: Duration::from_secs(8),
        },
        http2_max_concurrent_streams: 200,
        http2_max_header_list_bytes: HTTP2_HEADERS,
        http1_max_buf_bytes: HTTP1_BUF,
        // Below `docker stop`'s 10 s before SIGKILL, so a container stops
        // through its own shutdown.
        shutdown_grace: Duration::from_secs(5),
    };
}

/// The default HTTP/1 read buffer: hyper's own default, made explicit
/// (8 KiB + 100 × 4 KiB).
const HTTP1_BUF: usize = 8192 + 4096 * 100;

/// The default HTTP/2 header list.
const HTTP2_HEADERS: u32 = 64 << 10;

const fn larger(a: usize, b: usize) -> usize {
    if a > b { a } else { b }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use std::num::NonZeroU64;

    use super::{BodyReadDeadline, HttpLimits, MinDataRate};

    #[test]
    fn a_body_earns_time_in_proportion_to_its_size() {
        let deadline = BodyReadDeadline {
            base: Duration::from_secs(15),
            per_mib: Duration::from_secs(8),
        };
        assert_eq!(deadline.allowance(0), Some(Duration::ZERO));
        assert_eq!(deadline.allowance(1 << 20), Some(Duration::from_secs(8)));
        assert_eq!(deadline.allowance(512 << 10), Some(Duration::from_secs(4)));
        assert_eq!(deadline.allowance(10 << 20), Some(Duration::from_secs(80)));
        let huge = BodyReadDeadline {
            base: Duration::ZERO,
            per_mib: Duration::MAX,
        };
        assert_eq!(huge.allowance(2), None);
        assert_eq!(deadline.allowance(usize::MAX), None);
    }

    #[test]
    fn the_rate_is_checked_after_the_grace_over_the_whole_wait() {
        let rate = MinDataRate {
            bytes_per_second: NonZeroU64::new(240).unwrap(),
            grace: Duration::from_secs(5),
        };
        assert!(!rate.too_slow(0, Duration::from_secs(4)));
        assert!(rate.too_slow(0, Duration::from_secs(5)));
        assert!(!rate.too_slow(2400, Duration::from_secs(10)));
        assert!(rate.too_slow(2399, Duration::from_secs(10)));
        // No overflow at the extremes.
        assert!(!rate.too_slow(u64::MAX, Duration::from_secs(10)));
        assert!(rate.too_slow(0, Duration::MAX));
    }

    #[test]
    fn every_slot_is_reachable_with_the_default_connection_cap() {
        let http = HttpLimits::DEFAULT;
        assert!(http.max_connections > http.max_listeners + http.max_concurrent_requests);
        assert!(http.connection_idle_timeout > http.header_read_timeout);
    }

    #[test]
    fn body_allowance_saturates_instead_of_overflowing() {
        let read = HttpLimits::DEFAULT.body_read;
        assert_eq!(read.saturating_allowance(1 << 20), read.per_mib);
        assert_eq!(
            read.saturating_allowance(3 << 19),
            read.allowance(3 << 19).unwrap()
        );
        // Past what `allowance` holds (more than `u32::MAX` bytes, or a
        // product past `Duration::MAX`): the longest wait, never none.
        assert_eq!(read.allowance(usize::MAX), None);
        assert!(read.saturating_allowance(usize::MAX) > Duration::from_secs(1 << 40));
        let huge = BodyReadDeadline {
            base: read.base,
            per_mib: Duration::MAX,
        };
        assert_eq!(huge.allowance(usize::MAX), None);
        assert_eq!(huge.saturating_allowance(usize::MAX), Duration::MAX);
    }

    #[test]
    fn a_result_has_the_request_timeout_and_its_bytes_at_the_rate() {
        let limits = HttpLimits {
            request_timeout: Duration::from_secs(2),
            min_result_rate: NonZeroU64::new(1 << 20).unwrap(),
            ..HttpLimits::DEFAULT
        };
        assert_eq!(limits.result_deadline(0), Duration::from_secs(2));
        assert_eq!(
            limits.result_deadline(3 << 19),
            Duration::from_millis(3_500)
        );
        assert_eq!(
            HttpLimits::DEFAULT.result_deadline(u64::MAX),
            Duration::from_secs(60) + Duration::from_micros(u64::MAX / (64 << 10))
        );
    }
}
