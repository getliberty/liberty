//! The admission caps as flags (SEC-AB review H3), checked against each
//! other at startup (audit row `api/admission-limits-unvalidated`), and the
//! trusted reverse proxies whose clients they count (audit row
//! `api/trusted-proxy-peer`).

use clap::Parser;
use liberty_api::AppStateError;
use liberty_api::{TrustedProxies, TrustedProxy};
use liberty_core::{HttpLimits, Limits};
use std::time::Duration;

const DEFAULT_HTTP: HttpLimits = Limits::DEFAULT.http;

use super::ConfigError;
use super::tests::{Cli, DB, parse, state};

/// The admission caps and the text pool are flags, so a deployment behind
/// a reverse proxy can raise the per-peer cap; a client's part of the pool
/// follows the pool (`HttpLimits::body_share`).
#[tokio::test]
async fn the_per_peer_caps_and_the_text_pool_are_flags() {
    let config = parse(&[
        "--max-connections-per-peer",
        "9000",
        "--max-connections-per-network",
        "9000",
        "--body-memory-bytes",
        "17179869184",
    ]);
    let limits = *state(&config).unwrap().limits();
    assert_eq!(
        (
            limits.max_connections_per_peer,
            limits.max_connections_per_network,
            limits.body_memory
        ),
        (9000, 9000, 16 << 30)
    );
    assert_eq!(limits.body_memory_per_client, 2 << 30);
}

/// A per-peer cap of 0 would close every connection at accept; a network
/// cap below it would bind first: both refused, together, naming the flags.
#[tokio::test]
async fn a_per_peer_cap_of_zero_is_refused() {
    let error = state(&parse(&[
        "--max-connections-per-peer",
        "0",
        "--response-write-stall-ms",
        "1",
    ]))
    .unwrap_err();
    assert!(matches!(error, ConfigError::Limits(_)), "{error}");
    let message = error.to_string();
    assert!(
        message.starts_with("the limits break 2 rules:")
            && message.contains("LIBERTY_MAX_CONNECTIONS_PER_PEER")
            && message.contains("LIBERTY_RESPONSE_WRITE_STALL_MS")
            && message.contains("at least 1"),
        "{message}"
    );
    let below = parse(&["--max-connections-per-network", "10"]);
    let message = state(&below).unwrap_err().to_string();
    assert!(
        message.contains("LIBERTY_MAX_CONNECTIONS_PER_NETWORK"),
        "{message}"
    );
}

/// A text pool that cannot hold the largest request text (a whole head
/// of query string and the largest body) once parsed would refuse such
/// requests: refused, naming the flags and the smallest pool that works.
#[tokio::test]
async fn a_text_pool_below_the_largest_request_is_refused() {
    let error = state(&parse(&["--body-memory-bytes", "4096"])).unwrap_err();
    assert!(matches!(error, ConfigError::Limits(_)), "{error}");
    let message = error.to_string();
    let head = DEFAULT_HTTP.largest_request_head();
    let needed = HttpLimits::body_memory_for((10 << 20) + head).to_string();
    for named in [
        "LIBERTY_BODY_MEMORY_BYTES",
        "LIBERTY_MAX_QUERY_BODY_BYTES",
        &needed,
    ] {
        assert!(message.contains(named), "{named} in {message}");
    }
    // Smaller bodies fit a smaller pool; the query string still counts.
    let pool = HttpLimits::body_memory_for(12800 + head);
    let just_below = (pool - 1).to_string();
    let small_bodies = [
        "--max-body-bytes",
        "12800",
        "--max-query-body-bytes",
        "12800",
        "--max-mutate-body-bytes",
        "12800",
    ];
    let below = parse(&[&["--body-memory-bytes", &just_below][..], &small_bodies].concat());
    assert!(matches!(state(&below), Err(ConfigError::Limits(_))));
    let fits = pool.to_string();
    let small = parse(&[&["--body-memory-bytes", &fits][..], &small_bodies].concat());
    let limits = *state(&small).unwrap().limits();
    assert_eq!(
        (limits.body_memory, limits.body_memory_per_client),
        (pool, pool)
    );
}

/// With trusted proxies, the reserve kept for direct peers must leave the
/// proxies a connection and keep at least one; without them it is unused.
#[tokio::test]
async fn the_direct_connection_reserve_is_checked_when_proxies_are_trusted() {
    let proxied = |reserve: &str| {
        parse(&[
            "--trusted-proxies",
            "10.0.0.0/8",
            "--max-connections",
            "20000",
            "--direct-connection-reserve",
            reserve,
        ])
    };
    for refused in ["0", "20000"] {
        let error = state(&proxied(refused)).unwrap_err();
        let message = error.to_string();
        assert!(
            message.contains("LIBERTY_DIRECT_CONNECTION_RESERVE") && message.contains("at least 1"),
            "{message}"
        );
    }
    let kept = state(&proxied("100")).unwrap();
    assert_eq!(kept.limits().direct_connection_reserve, 100);
    let unproxied = parse(&["--direct-connection-reserve", "0"]);
    assert!(state(&unproxied).is_ok());
}

/// No proxy is trusted unless listed; a list reaches the state.
#[tokio::test]
async fn trusted_proxies_are_a_flag_and_none_by_default() {
    let none = state(&parse(&[])).unwrap();
    assert_eq!(none.trusted_proxies(), &TrustedProxies::default());
    let listed = parse(&["--trusted-proxies", "10.0.0.0/8, 192.0.2.1"]);
    let expected = ["10.0.0.0/8", "192.0.2.1"].map(|entry| entry.parse::<TrustedProxy>().unwrap());
    assert_eq!(
        state(&listed).unwrap().trusted_proxies(),
        &TrustedProxies::new(expected)
    );
}

/// An entry that is no address, or one that trusts everyone, stops the
/// server at startup with the entry named.
#[tokio::test]
async fn a_bad_trusted_proxy_is_refused_with_the_entry_named() {
    for (entry, says) in [
        ("proxy.internal", "not an address"),
        ("0.0.0.0/0", "wider than"),
        ("10.0.0.5/8", "host bits"),
    ] {
        let parsed = Cli::try_parse_from(
            std::iter::once("liberty")
                .chain(DB)
                .chain(["--trusted-proxies", entry]),
        );
        let error = parsed.err().unwrap().to_string();
        assert!(error.contains(entry) && error.contains(says), "{error}");
    }
}

#[tokio::test]
async fn the_idle_timeout_must_exceed_the_request_timeout() {
    let short = parse(&["--db-idle-in-transaction-timeout-ms", "60000"]);
    let error = state(&short).unwrap_err();
    assert!(
        matches!(
            error,
            ConfigError::State(AppStateError::IdleInTransactionWithinRequest { .. })
        ),
        "{error}"
    );
    assert!(
        error
            .to_string()
            .contains("LIBERTY_DB_IDLE_IN_TRANSACTION_TIMEOUT_MS"),
        "{error}"
    );
}

#[tokio::test]
async fn the_request_timeout_has_one_name() {
    let timeout = |args: &[&str]| parse(args).request_timeout();
    assert_eq!(timeout(&[]), Limits::DEFAULT.http.request_timeout);
    assert_eq!(
        timeout(&["--request-timeout-ms", "2500"]),
        Duration::from_millis(2500)
    );
    let args = ["liberty", DB[0], DB[1], "--query-timeout-ms", "1500"];
    assert_eq!(
        Cli::try_parse_from(args).unwrap_err().kind(),
        clap::error::ErrorKind::UnknownArgument
    );
}
