//! The plan per host size: budgets within the usable memory, floors kept,
//! operator values kept exactly, and the planned limits pass
//! [`Limits::check`].

use super::{AssetDemand, MemoryOverrides, MemoryPlan, PlanFit};
use crate::limits::{AssetLimits, HttpLimits, Limits};

const MIB: u64 = 1 << 20;
const GIB: u64 = 1 << 30;

/// One decode at the default 256-megapixel limit: 4 bytes a pixel plus
/// 1 MiB of decoder tables (`liberty-image` `decode_budget`).
const ONE_DECODE: AssetDemand = AssetDemand {
    one_decode_bytes: 256_000_000 * 4 + MIB,
};

fn plan(host: u64, assets: bool) -> MemoryPlan {
    let assets = assets.then_some(ONE_DECODE);
    MemoryPlan::for_host(
        Some(host),
        &Limits::DEFAULT,
        assets,
        MemoryOverrides::default(),
    )
}

/// What the plan's budgets add up to, the compiled-query cache included.
fn committed(plan: &MemoryPlan) -> u64 {
    let assets = plan
        .assets
        .map_or(0, |a| a.decode + a.upload + a.transform_cache);
    plan.query.bytes() + plan.body + plan.query_cache + assets
}

/// From the host where the floors fit upward, every plan stays within its
/// usable memory; the planned limits pass every rule.
#[test]
fn planned_budgets_never_exceed_the_usable_memory() {
    for (host, assets) in [
        (3 * GIB, false),
        (5 * GIB, true),
        (8 * GIB, true),
        (64 * GIB, true),
    ] {
        let plan = plan(host, assets);
        assert_eq!(plan.fit, PlanFit::Within, "{host}: {plan:?}");
        assert!(committed(&plan) <= plan.usable, "{host}: {plan:?}");
        assert_eq!(plan.usable, host / 4 * 3);
        assert_eq!(plan.query_cache, Limits::DEFAULT.query_cache.bytes);
        let mut limits = Limits::DEFAULT;
        plan.apply(&mut limits).expect("a 64-bit target");
        assert!(limits.check().is_ok(), "{host}: {limits:?}");
    }
}

/// The table in `deploy/README.md` ("Sizing memory"), from the code.
#[test]
fn the_budgets_per_host_size() {
    let mib = |bytes: u64| bytes / MIB;
    let row = |host: u64, assets: bool| {
        let plan = plan(host, assets);
        let a = plan
            .assets
            .map(|a| (mib(a.decode), mib(a.upload), mib(a.transform_cache)));
        (mib(plan.query.bytes()), mib(plan.body), a)
    };
    let body_floor =
        mib(HttpLimits::body_memory_for(Limits::DEFAULT.largest_request_text()) as u64);
    assert_eq!(body_floor, 1913);
    assert_eq!(row(3 * GIB, false), (358, 1913, None));
    assert_eq!(row(4 * GIB, false), (1126, 1913, None));
    assert_eq!(row(5 * GIB, true), (733, 1913, Some((977, 122, 61))));
    assert_eq!(row(6 * GIB, true), (1348, 1913, Some((977, 224, 112))));
    assert_eq!(row(8 * GIB, true), (2190, 1913, Some((1460, 365, 182))));
    assert_eq!(row(16 * GIB, true), (5461, 1913, Some((2048, 512, 256))));
    assert_eq!(row(64 * GIB, true), (21845, 4096, Some((2048, 512, 256))));
    // The smallest hosts the default request limits fit.
    let smallest = |assets| match plan(GIB, assets).fit {
        PlanFit::Overcommitted { smallest_host, .. } => mib(smallest_host),
        PlanFit::Within => 0,
    };
    assert_eq!((smallest(false), smallest(true)), (2935, 4371));
}

/// Below the floors the floors win, and the plan names the smallest host
/// they fit.
#[test]
fn a_host_below_the_floors_is_overcommitted_with_the_host_it_needs() {
    let small = plan(512 * MIB, true);
    let PlanFit::Overcommitted {
        committed: total,
        smallest_host,
    } = small.fit
    else {
        panic!("{small:?}");
    };
    assert_eq!(total, committed(&small));
    assert!(total > small.usable);
    assert!(smallest_host / 4 * 3 >= total);
    assert_eq!(small.query.bytes(), MemoryPlan::QUERY_FLOOR);
    assert_eq!(plan(smallest_host, true).fit, PlanFit::Within);
}

/// An operator's value is kept exactly; the plan sizes the rest around it.
#[test]
fn an_operator_value_wins() {
    let overrides = MemoryOverrides {
        body: Some(3 * GIB),
        transform_cache: Some(MIB),
        ..MemoryOverrides::default()
    };
    let plan = MemoryPlan::for_host(Some(8 * GIB), &Limits::DEFAULT, Some(ONE_DECODE), overrides);
    assert_eq!(plan.body, 3 * GIB);
    assert_eq!(plan.assets.map(|a| a.transform_cache), Some(MIB));
    assert!(committed(&plan) <= plan.usable);
    let mut limits = Limits::DEFAULT;
    plan.apply(&mut limits).expect("a 64-bit target");
    assert_eq!(limits.http.body_memory, 3 << 30);
    assert_eq!(
        limits.http.body_memory_per_client,
        HttpLimits::body_share(3 << 30, limits.largest_request_text())
    );
}

/// An unknown host is planned as [`MemoryPlan::UNKNOWN_HOST_BYTES`]; a huge
/// one reaches every ceiling but the query memory's.
#[test]
fn unknown_and_huge_hosts() {
    let unknown = MemoryPlan::for_host(None, &Limits::DEFAULT, None, MemoryOverrides::default());
    assert_eq!(unknown.host, MemoryPlan::UNKNOWN_HOST_BYTES);
    let huge = plan(u64::MAX, true);
    let ceiling = AssetLimits::DEFAULT;
    let assets = huge.assets.unwrap();
    assert_eq!(assets.decode, ceiling.decode_memory_bytes);
    assert_eq!(huge.body, HttpLimits::DEFAULT.body_memory as u64);
    assert!(huge.query.bytes() > 1 << 60);
}
