//! Unit tests of `config/serve.rs`.

use std::num::NonZeroU64;

use clap::Parser;
use liberty_core::{AuthLimits, LimitViolation, MemoryOverrides, MinDataRate, MinResponseRate};

use super::*;
use crate::config::cors::CorsConfigError;
use crate::database::management_service;
use crate::host_memory::HostMemory;

#[derive(Debug, Parser)]
pub(super) struct Cli {
    #[command(flatten)]
    config: ServeConfig,
}

pub(super) const DB: [&str; 2] = ["--database-url", "postgres://u@127.0.0.1:1/db"];

pub(super) fn parse(args: &[&str]) -> ServeConfig {
    Cli::try_parse_from(
        std::iter::once("liberty")
            .chain(DB)
            .chain(args.iter().copied()),
    )
    .unwrap()
    .config
}

/// A store that never connects (these tests read flags only).
pub(super) fn store(config: &ServeConfig) -> Store {
    Store::connect_lazy(&config.database.store_config()).unwrap()
}

/// A file-descriptor limit no test reaches.
const FILES: FileLimit = FileLimit::new(1 << 20);

/// The API state `config` describes, over a store that never connects, on
/// a host of unknown memory without asset storage.
pub(super) fn state(config: &ServeConfig) -> Result<AppState, ConfigError> {
    let budgets = config.budgets(FILES, HostMemory::Unknown, false)?;
    let (setup, store) = (config.dev_setup().unwrap(), store(config));
    let auth = setup.authenticator(store.catalog().clone(), &AuthLimits::DEFAULT, None);
    let tel = Telemetry::disabled();
    let service = Arc::new(management_service(&store, budgets.limits.get(), None).unwrap());
    config.app_state(store, &budgets, setup, auth, None, tel, None, service)
}

/// The dev login wired with its user, project and allowlist (values of
/// these tests, not the devenv's; the guard itself: `bootstrap` tests).
#[tokio::test]
async fn the_dev_flags_and_origins_configure_the_state() {
    let config = parse(&[
        "--dev-login",
        "true",
        "--dev-user-id",
        "u1",
        "--dev-user-name",
        "Test User",
        "--dev-user-email",
        "u1@example.test",
        "--dev-project",
        "proj1",
        "--cors-origins",
        "proj1=http://localhost:3000",
    ]);
    let state = state(&config).unwrap();
    assert!(state.dev_login().is_some());
    let proj1: liberty_core::ProjectId = "proj1".parse().unwrap();
    let origins = ["http://localhost:3000"
        .parse::<liberty_core::Origin>()
        .unwrap()]
    .into();
    assert_eq!(
        *state.cors(),
        CorsPolicy::Allowlist([(proj1.clone(), origins)].into())
    );
    let anonymous = liberty_auth::Credentials::Anonymous;
    let identity = state.auth().authenticate(Some(&proj1), &anonymous).await;
    assert!(identity.is_ok());
}

#[tokio::test]
async fn permissive_cors_is_refused_on_a_public_bind() {
    let config = parse(&["--listen", "0.0.0.0:7350", "--cors-dev-permissive", "true"]);
    assert_eq!(
        state(&config).err(),
        Some(ConfigError::Cors(CorsConfigError::PermissiveOnPublicBind(
            config.listen
        )))
    );
    let error = state(&config).err().unwrap().to_string();
    assert!(error.contains("LIBERTY_CORS_ORIGINS"), "{error}");
}

#[tokio::test]
async fn defaults_are_loopback_localhost_and_no_cors() {
    let config = parse(&[]);
    assert_eq!(config.listen, "127.0.0.1:7350".parse().unwrap());
    let state = state(&config).unwrap();
    assert_eq!(*state.hosts(), HostConfig::default());
    assert_eq!(*state.cors(), CorsPolicy::default());
    let db = config.database.store_config();
    assert_eq!(db.max_connections, 32);
    // The memory budgets are planned for the unknown host
    // (`MemoryPlan::UNKNOWN_HOST_BYTES`); every other bound is the default.
    let plan = MemoryPlan::for_host(None, &Limits::DEFAULT, None, MemoryOverrides::default());
    let mut planned = Limits::DEFAULT;
    plan.apply(&mut planned).unwrap();
    assert_eq!(*state.limits(), planned.http);
    assert!(state.limits().body_memory < Limits::DEFAULT.http.body_memory);
    // Slots: the pool less its write reserve (4 of 32) and the export
    // slots (4); memory split over them.
    assert_eq!(state.query_slots().get(), 24);
    let each = plan.query.per_evaluation(state.query_slots());
    assert_eq!(state.query_limits().memory, each);
    assert_eq!(*state.request_limits(), Limits::DEFAULT.request);
    assert_eq!(db.options.pushdown, liberty_store::PushdownMode::On);
}

/// The builder's rule, reported with the flags that set its fields.
#[tokio::test]
async fn body_limits_are_flags() {
    let config = parse(&["--max-query-body-bytes", "42"]);
    let state = state(&config).unwrap();
    assert_eq!(state.request_limits().query_body_bytes, 42);
    assert_eq!(
        state.request_limits().max_body_bytes,
        Limits::DEFAULT.request.max_body_bytes
    );
}

#[tokio::test]
async fn the_connection_cap_is_checked_naming_its_variable() {
    for cap in ["0", "100"] {
        let config = parse(&["--max-connections", cap]);
        let error = state(&config).err().unwrap();
        assert!(matches!(error, ConfigError::Connections(_)), "{error}");
        assert!(
            error.to_string().contains("LIBERTY_MAX_CONNECTIONS"),
            "{error}"
        );
    }
    let config = parse(&["--max-connections", "20000"]);
    assert_eq!(state(&config).unwrap().limits().max_connections, 20_000);
}

#[tokio::test]
async fn connection_and_body_timeouts_are_flags() {
    let config = parse(&[
        "--connection-idle-timeout-ms",
        "1500",
        "--body-read-ms-per-mib",
        "250",
        "--shutdown-grace-ms",
        "700",
        "--response-write-stall-ms",
        "40000",
        "--min-response-bytes-per-sec",
        "100",
        "--min-response-rate-grace-ms",
        "2000",
        "--max-connection-age-ms",
        "90000",
        "--max-requests-per-connection",
        "7",
    ]);
    let limits = *state(&config).unwrap().limits();
    assert_eq!(limits.connection_idle_timeout, Duration::from_millis(1500));
    assert_eq!(limits.body_read.per_mib, Duration::from_millis(250));
    assert_eq!(limits.body_read.base, DEFAULT.body_read.base);
    assert_eq!(limits.shutdown_grace, Duration::from_millis(700));
    assert_eq!(limits.response_write_stall, Duration::from_secs(40));
    assert_eq!(
        limits.min_response_rate,
        MinResponseRate::Enforced(MinDataRate {
            bytes_per_second: NonZeroU64::new(100).unwrap(),
            grace: Duration::from_secs(2),
        })
    );
    assert_eq!(limits.max_connection_age, Duration::from_secs(90));
    assert_eq!(limits.max_requests_per_connection.get(), 7);
    let short = parse(&["--response-write-stall-ms", "15000"]);
    let error = state(&short).unwrap_err();
    assert!(
        matches!(
            &error,
            ConfigError::Limits(limits)
                if matches!(limits.violations[..], [LimitViolation::WriteStallWithinHeartbeat { .. }])
        ),
        "{error}"
    );
    assert!(
        error
            .to_string()
            .contains("LIBERTY_RESPONSE_WRITE_STALL_MS"),
        "{error}"
    );
}

#[tokio::test]
async fn the_minimum_response_rate_is_off_only_when_asked() {
    let off = parse(&["--min-response-bytes-per-sec", "off"]);
    let limits = *state(&off).unwrap().limits();
    assert_eq!(limits.min_response_rate, MinResponseRate::Disabled);
    let defaults = *state(&parse(&[])).unwrap().limits();
    assert_eq!(defaults.min_response_rate, DEFAULT.min_response_rate);
    for refused in ["0", "fast"] {
        let parsed = Cli::try_parse_from(
            std::iter::once("liberty")
                .chain(DB)
                .chain(["--min-response-bytes-per-sec", refused]),
        );
        let error = parsed.err().unwrap().to_string();
        assert!(error.contains("off"), "{error}");
    }
    for zero in ["--max-requests-per-connection", "--max-connection-age-ms"] {
        let parsed = Cli::try_parse_from(std::iter::once("liberty").chain(DB).chain([zero, "0"]));
        assert!(parsed.is_err(), "{zero} 0");
    }
    let grace = parse(&[
        "--min-response-bytes-per-sec",
        "off",
        "--min-response-rate-grace-ms",
        "100",
    ]);
    let error = state(&grace).unwrap_err();
    assert!(matches!(error, ConfigError::GraceWithoutRate(_)), "{error}");
    assert!(error.to_string().contains("`off`"), "{error}");
}

#[tokio::test]
async fn the_database_url_is_required() {
    assert!(Cli::try_parse_from(["liberty"]).is_err());
}

#[tokio::test]
async fn flags_override_defaults() {
    let config = parse(&[
        "--listen",
        "0.0.0.0:9000",
        "--api-suffixes",
        "lake.test,localhost",
    ]);
    assert_eq!(config.listen, "0.0.0.0:9000".parse().unwrap());
    let hosts = state(&config).unwrap().hosts().clone();
    assert_eq!(hosts.suffixes(), ["lake.test", "localhost"]);
    let loopback = parse(&["--cors-dev-permissive", "true"]);
    assert_eq!(*state(&loopback).unwrap().cors(), CorsPolicy::DevPermissive);
}

#[tokio::test]
async fn the_interception_suffixes_route_sanity_hosts_to_projects() {
    // What `cargo xtask serve` passes in LIBERTY_API_SUFFIXES.
    let suffixes = std::iter::once(LOCAL_API_SUFFIX)
        .chain(liberty_wire::hosts::SANITY_API_SUFFIXES.iter().copied())
        .collect::<Vec<_>>()
        .join(",");
    let state = { state(&parse(&["--api-suffixes", &suffixes])).unwrap() };
    for suffix in liberty_wire::hosts::SANITY_API_SUFFIXES {
        let host = format!("e2eproj1.{suffix}");
        assert_eq!(
            liberty_api::parse_host(&host, state.hosts()),
            Ok(liberty_api::HostTarget::Project(
                "e2eproj1".parse().unwrap()
            )),
            "{host}"
        );
    }
}

#[tokio::test]
async fn invalid_suffixes_are_rejected() {
    let config = parse(&["--api-suffixes", "a b"]);
    assert!(state(&config).is_err());
}
