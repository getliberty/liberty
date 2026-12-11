//! `instance.metrics`: live runtime and queue telemetry for instance
//! administrators and the local operator only; tenant admins are refused and
//! their denial is audited.

use std::sync::Arc;

use liberty_manage::instance::{
    HostMetrics, MemoryPressure, Metrics, MetricsReader, PoolMetrics, PoolUsage, ProcessMetrics,
    ProcessRuntimeSample, QueryCacheMetrics, RealtimeMetrics,
};
use liberty_manage::{Action, Error, Memberships, Mode, Outcome, ProjectRole, Requirement};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::fake::{
    Lake, applied, mcp, operator, organization_admin, project_member, refused, robot,
};

struct FixedMetrics(ProcessRuntimeSample);

impl MetricsReader for FixedMetrics {
    fn sample(&self) -> ProcessRuntimeSample {
        self.0
    }
}

fn sample_fixture() -> ProcessRuntimeSample {
    ProcessRuntimeSample {
        process: ProcessMetrics {
            uptime_seconds: 3600,
            rss_bytes: 128 << 20,
            virtual_bytes: 512 << 20,
            cpu_percent: 12.5,
        },
        host: HostMetrics {
            memory_used_bytes: 8 << 30,
            memory_total_bytes: 16 << 30,
            swap_used_bytes: Some(0),
            swap_total_bytes: Some(2 << 30),
            compressed_bytes: Some(512 << 20),
            pressure: Some(MemoryPressure::Normal),
            stall_percent: None,
            cpu_count: 8,
            cpu_usage_percent: 25.0,
            load_avg_1m: 1.25,
            load_avg_5m: 1.1,
            load_avg_15m: 0.9,
        },
        pools: PoolMetrics {
            primary: PoolUsage {
                used: 3,
                idle: 5,
                max: 20,
                pending: 0,
            },
            commit: PoolUsage {
                used: 1,
                idle: 3,
                max: 8,
                pending: 0,
            },
        },
        realtime: Some(RealtimeMetrics {
            active_listeners: 14,
            max_listeners: 1000,
            active_presence_sockets: 6,
            active_presence_rooms: 2,
            requests_in_use: 4,
            requests_max: 256,
            query_slots_in_use: 2,
            query_slots_max: 16,
        }),
        query_cache: Some(QueryCacheMetrics {
            entries: 42,
            weight_bytes: 2 << 20,
            max_weight_bytes: 64 << 20,
            hits: 900,
            misses: 100,
            evictions: 3,
        }),
    }
}

#[sqlx::test(migrations = false)]
async fn instance_metrics_requires_instance_admin_and_returns_adapter_and_queue_counts(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let sysadmin = Memberships {
        organizations: vec![],
        projects: vec![],
        instance_admin: true,
    };
    let members = [
        ("sysadmin", sysadmin),
        ("orgadmin", organization_admin("acme")),
        (
            "projadmin",
            project_member("p1", &[ProjectRole::Administrator]),
        ),
    ];
    let lake = Lake::new(pool, connect, &members).await;
    let sample = sample_fixture();
    let service = lake.service().with_metrics(Arc::new(FixedMetrics(sample)));

    // Tenant admins without instance standing are refused and audited.
    for denied_id in ["orgadmin", "projadmin"] {
        let res = applied(&service, &mcp(&robot(denied_id)), Metrics {}, None).await;
        refused(res, |error| {
            matches!(
                error,
                Error::Forbidden {
                    missing: Requirement::InstanceAdmin(Action::Read)
                }
            )
        });
    }
    assert_eq!(lake.log().await.denied.len(), 2);

    // Instance admin gets exact adapter telemetry + live DB queue counts.
    let snap = applied(&service, &mcp(&robot("sysadmin")), Metrics {}, None)
        .await
        .unwrap();
    assert_eq!(snap.process, sample.process);
    assert_eq!(snap.host, sample.host);
    assert_eq!(snap.pools, sample.pools);
    assert_eq!(snap.realtime, sample.realtime);
    assert_eq!(snap.query_cache, sample.query_cache);
    assert_eq!(snap.queues.pending_txns, 0);
    assert_eq!(snap.queues.unflushed_sequencer_batches, 0);
    assert_eq!(snap.queues.webhook_pending, 0);
    assert_eq!(snap.queues.webhook_failed, 0);
    assert!(!snap.queues.capped);

    // Local operator succeeds, and dry run on a read still returns Applied.
    let Outcome::Applied(op_snap) = service
        .run(&operator(), Metrics {}, Mode::DryRun, None)
        .await
        .unwrap()
    else {
        panic!("read command should return Applied even in DryRun");
    };
    assert_eq!(op_snap, snap);
}
