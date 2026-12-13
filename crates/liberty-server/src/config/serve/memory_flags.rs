//! The memory budgets `serve` runs with: sized from the host unless a
//! flag sets them (audit rows `server/default-budgets-oversubscribe-hosts`,
//! `server/body-memory-fixed-default`), the compiled-query cache
//! included.

use liberty_core::{AssetLimits, HttpLimits, LimitViolation, PlanFit};

use liberty_core::AuthLimits;

use super::tests::{parse, store};
use super::*;
use crate::database::{QueryMemoryInvalid, management_service};

const GIB: u64 = 1 << 30;
const FILES: FileLimit = FileLimit::new(1 << 20);

/// A small container gets small budgets that fit it; a large host gets
/// the ceilings (the defaults of a large host).
#[test]
fn the_budgets_follow_the_host() {
    let config = parse(&[]);
    let small = config
        .budgets(FILES, HostMemory::Container(5 * GIB), true)
        .unwrap();
    assert_eq!(small.plan.fit, PlanFit::Within);
    let limits = small.limits.get();
    let assets = limits.assets.decode_memory_bytes
        + limits.assets.upload_memory_bytes
        + limits.assets.l1_cache_bytes;
    let total = small.query_memory().bytes() + limits.http.body_memory as u64 + assets;
    assert!(total <= 5 * GIB / 4 * 3, "{total}");
    let large = config
        .budgets(FILES, HostMemory::Physical(64 * GIB), true)
        .unwrap();
    let limits = large.limits.get();
    assert_eq!(limits.http.body_memory, HttpLimits::DEFAULT.body_memory);
    assert_eq!(
        limits.assets.decode_memory_bytes,
        AssetLimits::DEFAULT.decode_memory_bytes
    );
}

/// Every memory flag wins over the plan; the plan sizes the rest.
#[test]
fn the_memory_flags_win() {
    let config = parse(&[
        "--db-query-memory-mib",
        "512",
        "--body-memory-bytes",
        "2147483648",
        "--asset-decode-memory-bytes",
        "1610612736",
        "--asset-upload-memory-bytes",
        "209715200",
        "--asset-transform-cache-bytes",
        "1048576",
    ]);
    let budgets = config
        .budgets(FILES, HostMemory::Container(8 * GIB), true)
        .unwrap();
    let limits = budgets.limits.get();
    assert_eq!(budgets.query_memory().bytes(), 512 << 20);
    assert_eq!(limits.http.body_memory, 2 << 30);
    assert_eq!(limits.assets.decode_memory_bytes, 1536 << 20);
    assert_eq!(limits.assets.upload_memory_bytes, 200 << 20);
    assert_eq!(limits.assets.l1_cache_bytes, 1 << 20);
}

/// A value below its floor is refused with every broken rule named; a
/// host below the floors is planned at them and reported as overcommitted.
#[test]
fn values_below_their_floors_are_refused_and_small_hosts_reported() {
    let low = parse(&["--asset-upload-memory-bytes", "1"]);
    let error = low
        .budgets(FILES, HostMemory::Container(8 * GIB), true)
        .unwrap_err();
    assert!(
        matches!(
            &error,
            ConfigError::Limits(limits)
                if matches!(limits.violations[..], [LimitViolation::UploadMemory(_)])
        ),
        "{error}"
    );
    let tiny = parse(&[])
        .budgets(FILES, HostMemory::Container(GIB / 2), true)
        .unwrap();
    assert!(matches!(tiny.plan.fit, PlanFit::Overcommitted { .. }));
    let zero = parse(&["--db-query-memory-mib", "0"]);
    let error = zero.budgets(FILES, HostMemory::Unknown, false).unwrap_err();
    assert!(
        matches!(error, ConfigError::QueryMemory(QueryMemoryInvalid::Zero)),
        "{error}"
    );
}

/// The compiled queries the state keeps are bounded by the limits `serve`
/// runs with (here: a cache that keeps none), not the defaults.
#[tokio::test]
async fn the_compiled_query_cache_follows_the_limits() {
    let config = parse(&[]);
    let mut budgets = config.budgets(FILES, HostMemory::Unknown, false).unwrap();
    let none = liberty_core::QueryCacheLimits {
        bytes: 0,
        ..Limits::DEFAULT.query_cache
    };
    budgets.limits = Limits {
        query_cache: none,
        ..*budgets.limits.get()
    }
    .check()
    .unwrap();
    let (setup, store) = (config.dev_setup().unwrap(), store(&config));
    let auth = setup.authenticator(store.catalog().clone(), &AuthLimits::DEFAULT, None);
    let service = Arc::new(management_service(&store, budgets.limits.get(), None).unwrap());
    let tel = Telemetry::disabled();
    let state = config
        .app_state(store, &budgets, setup, auth, None, tel, None, service)
        .unwrap();
    let project: liberty_core::ProjectId = "p1".parse().unwrap();
    let cx = liberty_groq::EvalContext::new(liberty_groq::DateTime::EPOCH);
    let options = liberty_groq::ParseOptions::default();
    let cache = state.compiled_queries();
    cache
        .compile(&project, "*[_type == 'post']", &options, &cx)
        .unwrap();
    assert!(cache.is_empty(), "kept {} queries", cache.len());
}
