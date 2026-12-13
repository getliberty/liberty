//! The transform cache's observable counters are the cache's own counters.

use liberty_api::telemetry::{Attribute, AttributeValue, cache_points};
use liberty_assets::CacheCounters;
use liberty_core::telemetry::{AttributeKey, ObservableCounter};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::cdn::fixture::{Cdn, png};

type Points = Vec<(u64, Vec<Attribute>)>;

fn points(counters: &CacheCounters, instrument: ObservableCounter) -> Points {
    let mut out = Vec::new();
    cache_points(counters, instrument, &mut |value, attributes| {
        out.push((value, attributes.to_vec()));
    });
    out
}

fn labelled(points: &Points, key: AttributeKey, label: &'static str) -> u64 {
    let wanted = Some(AttributeValue::Static(label));
    let mut matching = points.iter().filter(|(_, attributes)| {
        attributes.iter().find(|a| a.key == key).map(|a| a.value) == wanted
    });
    let (value, _) = matching.next().expect("a point with that label");
    assert!(matching.next().is_none(), "one point per label");
    *value
}

#[sqlx::test]
async fn cache_instruments_read_cache_counters(pool: PgPoolOptions, connect: PgConnectOptions) {
    let cdn = Cdn::new(pool, &connect).await;
    let image = cdn.image("d1", png(8, 6)).await;
    let path = format!("/images/p1/d1/{}?w=4", image.file);
    let before = cdn.assets.counters().cache;

    assert_eq!(cdn.get(&path, &[]).await.status, 200);
    let rendered = cdn.assets.counters().cache;
    assert_eq!(cdn.get(&path, &[]).await.status, 200);
    let hit = cdn.assets.counters().cache;

    // The render moved the cache's own counter by one, and the instrument
    // reports exactly that counter: no second count.
    assert_eq!(rendered.renders - before.renders, 1);
    let renders = |c: &CacheCounters| points(c, ObservableCounter::TransformCacheRenders);
    assert_eq!(
        renders(&rendered)[0].0 - renders(&before)[0].0,
        rendered.renders - before.renders
    );
    assert_eq!(renders(&hit)[0].0, hit.renders, "a hit does not render");

    let hits = |c: &CacheCounters, layer| {
        labelled(
            &points(c, ObservableCounter::TransformCacheHits),
            AttributeKey::LibertyCacheLayer,
            layer,
        )
    };
    assert_eq!(hits(&hit, "memory") - hits(&rendered, "memory"), 1);
    assert_eq!(hits(&hit, "memory"), hit.memory_hits);
    assert_eq!(hits(&hit, "derived"), hit.derived_hits);

    let after_writes = cdn.assets.counters().cache;
    let writes = points(&after_writes, ObservableCounter::TransformCacheWrites);
    let write = |label| labelled(&writes, AttributeKey::LibertyCacheWrite, label);
    assert_eq!(write("written"), after_writes.derived_writes);
    assert_eq!(write("failed"), after_writes.derived_write_failures);
    assert_eq!(write("skipped"), after_writes.derived_writes_skipped);
}
