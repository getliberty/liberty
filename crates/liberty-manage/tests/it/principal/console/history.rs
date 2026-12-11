//! Instance history is restricted to Console administrators and bounded selections.

use std::sync::Arc;

use liberty_core::ManagementLimits;
use liberty_manage::instance::{
    HistoryMetric, HistoryPoint, HistoryResult, HistoryStatus, HistoryWindow, MetricsHistory,
    MetricsHistoryReader, ProjectUsage,
};
use liberty_manage::{Action, ClientKey, Command, Requirement, ResolveError, Service};
use liberty_store::PrincipalKind;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::Login;
use crate::fake::{Lake, applied, console, organization_admin, project_member};

struct Cache;

impl MetricsHistoryReader for Cache {
    fn project_history(&self, usage: ProjectUsage, created_at: i64) -> HistoryResult {
        assert_eq!(usage.project.as_str(), "p1");
        assert!(created_at > 0);
        HistoryResult {
            status: HistoryStatus::Ready,
            step_seconds: usage.window.step_seconds(),
            points: Vec::new(),
        }
    }

    fn history(&self, window: HistoryWindow, metric: HistoryMetric) -> HistoryResult {
        assert_eq!(
            (window, metric),
            (HistoryWindow::Day, HistoryMetric::PoolWait)
        );
        HistoryResult {
            status: HistoryStatus::Ready,
            points: vec![HistoryPoint {
                at: 900,
                value: None,
            }],
            step_seconds: window.step_seconds(),
        }
    }
}

#[sqlx::test(migrations = false)]
async fn instance_history_reads_only_the_authorized_console_cache(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let login = Login::new(pool, connect).await;
    let service = Service::for_store(&login.store, ManagementLimits::DEFAULT).unwrap();
    let cookie = login.cookie().await;
    let authorize = || login.console.authorize(cookie.expose(), ClientKey::LOCAL);
    assert!(matches!(
        authorize().await,
        Err(ResolveError::InsufficientScope)
    ));
    assert_eq!(
        MetricsHistory::ENTRY.requires(),
        Requirement::InstanceAdmin(Action::Read)
    );
    login
        .store
        .access()
        .instance_admins()
        .grant(PrincipalKind::User, login.user.as_str(), "operator")
        .await
        .unwrap();
    let context = authorize().await.unwrap();
    let request = || {
        serde_json::from_value::<MetricsHistory>(json!({
            "window": "day", "metric": "poolWait"
        }))
        .unwrap()
    };
    let disabled = applied(&service, &context, request(), None).await.unwrap();
    assert_eq!(disabled.status, HistoryStatus::Disabled);
    assert_eq!(disabled.points, []);
    let service = service.with_metrics_history(Arc::new(Cache));
    let series = applied(&service, &context, request(), None).await.unwrap();
    assert_eq!(
        serde_json::to_value(series).unwrap(),
        json!({
            "status": "ready", "points": [{"at":900, "value":null}], "stepSeconds":900
        })
    );
}

#[test]
fn history_accepts_only_predefined_series_and_ranges() {
    for invalid in [
        json!({"window": "minute", "metric": "requests"}),
        json!({"window": "day", "metric": "arbitrary"}),
        json!({"window": "week", "metric": "latency", "query": "arbitrary"}),
    ] {
        assert!(serde_json::from_value::<MetricsHistory>(invalid).is_err());
    }
    for (window, intervals) in [
        (HistoryWindow::Hour, 60),
        (HistoryWindow::Day, 96),
        (HistoryWindow::Week, 168),
        (HistoryWindow::Month, 120),
    ] {
        assert_eq!(window.seconds(), intervals * window.step_seconds());
    }
}

#[sqlx::test(migrations = false)]
async fn console_project_history_resolves_the_admin_target_before_cache_access(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    use liberty_manage::{Error, Principal, ProjectRole};
    let admin = Principal::User("admin".parse().unwrap());
    let dev = Principal::User("dev".parse().unwrap());
    let viewer = Principal::User("viewer".parse().unwrap());
    let owner = Principal::User("owner".parse().unwrap());
    let lake = Lake::with_principals(
        pool,
        connect,
        &[
            (
                admin.clone(),
                project_member("p1", &[ProjectRole::Administrator]),
            ),
            (dev.clone(), project_member("p1", &[ProjectRole::Developer])),
            (viewer.clone(), project_member("p1", &[ProjectRole::Viewer])),
            (owner.clone(), organization_admin("acme")),
        ],
    )
    .await;
    let service = lake.service();
    let request = |project: &str| {
        serde_json::from_value::<ProjectUsage>(
            json!({"project":project,"metric":"requests","window":"week"}),
        )
        .unwrap()
    };
    let admin = console(&admin);
    let disabled = applied(&service, &admin, request("p1"), None)
        .await
        .unwrap();
    assert_eq!(disabled.status, HistoryStatus::Disabled);
    let service = service.with_metrics_history(Arc::new(Cache));
    let series = applied(&service, &admin, request("p1"), None)
        .await
        .unwrap();
    assert_eq!(series.status, HistoryStatus::Ready);
    for principal in [dev, viewer, owner] {
        let denied = applied(&service, &console(&principal), request("p1"), None).await;
        assert!(
            matches!(denied, Err(Error::Forbidden { .. })),
            "{principal:?}: {denied:?}"
        );
    }
    for project in ["p2", "r1"] {
        let foreign = applied(&service, &admin, request(project), None).await;
        assert!(matches!(foreign, Err(Error::NotFound(_))));
    }
    for invalid in [
        json!({"project":"p1","window":"week","metric":"hostCpu"}),
        json!({"project":"p1","window":"week","metric":"requests","query":"arbitrary"}),
    ] {
        assert!(serde_json::from_value::<ProjectUsage>(invalid).is_err());
    }
}
