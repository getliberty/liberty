//! Range decoding, request coalescing and transport policy.

use super::*;
use serde_json::json;

#[test]
fn padded_points_cover_the_whole_aligned_window() {
    let range = Range::new(HistoryWindow::Hour, 3659);
    let response = json!({"status":"success","data":{"resultType":"matrix","result":[
        {"values":[[60,"4"],[120,"NaN"],[240,"0"]]}
    ]}});
    let points = range.decode(&response).unwrap();
    assert_eq!(points.len(), 61);
    assert_eq!(points[0], HistoryPoint { at: 0, value: None });
    assert_eq!(points[1].value, Some(4.0));
    assert_eq!(points[2].value, None);
    assert_eq!(points[3].value, None);
    assert_eq!(points[4].value, Some(0.0));
    assert_eq!(
        points[60],
        HistoryPoint {
            at: 3600,
            value: None
        }
    );
}

#[test]
fn month_ends_on_the_last_minute_even_before_a_full_step_has_elapsed() {
    let range = Range::new(HistoryWindow::Month, 1_800_000_119);
    let points = range
        .decode(&json!({"status":"success","data":{"resultType":"matrix","result":[]}}))
        .unwrap();
    assert_eq!(points.last().unwrap().at, 1_800_000_060);
    assert_eq!(
        points[1].at - points[0].at,
        i64::from(HistoryWindow::Month.step_seconds())
    );
    assert!(points.iter().all(|point| point.value.is_none()));
}

#[test]
fn rejects_ambiguous_malformed_or_off_grid_series() {
    let range = Range::new(HistoryWindow::Hour, 3600);
    for result in [
        json!([{"values":[]},{"values":[]}]),
        json!([{"values":[[0,"broken"]]}]),
        json!([{"values":[[61,"2"]]}]),
        json!([{"values":[[0,"1"], [0,"2"]]}]),
    ] {
        assert!(
            range
                .decode(&json!({"status":"success","data":{"resultType":"matrix","result":result}}))
                .is_err()
        );
    }
}

async fn repeated_reads(reply: http::Response<String>) -> HistoryResult {
    use axum::{Router, routing::get};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::net::TcpListener;

    let calls = Arc::new(AtomicUsize::new(0));
    let observed = calls.clone();
    let app = Router::new().route(
        "/query",
        get(move |request: Request<Body>| async move {
            observed.fetch_add(1, Ordering::SeqCst);
            assert_eq!(request.headers()[AUTHORIZATION], "Bearer local");
            let query = request.uri().query().unwrap();
            assert!(
                query.contains("query=")
                    && query.contains("start=")
                    && query.contains("end=")
                    && query.contains("step=60")
            );
            reply
        }),
    );
    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let source = HistorySource {
        endpoint: format!("http://{}/query", socket.local_addr().unwrap())
            .parse()
            .unwrap(),
        authorization: Some(http::HeaderValue::from_static("Bearer local")),
        job: "test".into(),
    };
    let reader = HistoryReader::new(source).unwrap();
    let read = || reader.history(HistoryWindow::Hour, HistoryMetric::Requests);
    for _ in 0..10 {
        assert_eq!(read().status, HistoryStatus::Pending);
    }
    let observer = reader.clone();
    let finished = async move {
        while observer
            .history(HistoryWindow::Hour, HistoryMetric::Requests)
            .status
            == HistoryStatus::Pending
        {
            tokio::task::yield_now().await;
        }
    };
    timeout(
        TIMEOUT,
        axum::serve(socket, app).with_graceful_shutdown(finished),
    )
    .await
    .unwrap()
    .unwrap();
    let cached = read();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    cached
}

#[tokio::test]
async fn repeated_reads_coalesce_and_cache_a_bounded_range() {
    let matrix = json!({"status":"success","data":{"resultType":"matrix","result":[]}});
    let result = repeated_reads(http::Response::new(matrix.to_string())).await;
    assert_eq!(result.status, HistoryStatus::Ready);
}

#[tokio::test]
async fn redirects_and_oversized_responses_are_unavailable() {
    let redirect = http::Response::builder()
        .status(307)
        .header(http::header::LOCATION, "/query")
        .body(String::new())
        .unwrap();
    let mut large =
        json!({"status":"success","data":{"resultType":"matrix","result":[]}}).to_string();
    large.push_str(&" ".repeat(MAX_BYTES));
    for reply in [redirect, http::Response::new(large)] {
        let result = repeated_reads(reply).await;
        assert_eq!(result.status, HistoryStatus::Unavailable);
        assert_eq!(result.points, Vec::<HistoryPoint>::new());
    }
}

#[tokio::test]
async fn project_cache_is_scoped_and_comparison_windows_are_adjacent() {
    let source = HistorySource {
        endpoint: "http://127.0.0.1/query".parse().unwrap(),
        authorization: None,
        job: "test".into(),
    };
    let reader = HistoryReader::new(source).unwrap();
    // Saturation must still serve exact cache hits, but may not spawn more work.
    let _slots = reader
        .slots
        .acquire_many(u32::try_from(MAX_FETCHES).unwrap())
        .await
        .unwrap();
    let request = |project: &str, previous: bool| ProjectUsage {
        project: project.parse().unwrap(),
        window: HistoryWindow::Day,
        metric: liberty_manage::instance::UsageMetric::Requests,
        previous,
    };
    let key = Key::Project(request("p1", false), 100);
    let before = Key::Project(request("p1", true), 100);
    let now = 1_800_000_119;
    assert_eq!(before.range(now).end, key.range(now).start);
    reader.cache.lock().unwrap().insert(
        key,
        Entry {
            result: HistoryResult {
                status: HistoryStatus::Ready,
                points: vec![HistoryPoint {
                    at: now,
                    value: Some(5.0),
                }],
                step_seconds: HistoryWindow::Day.step_seconds(),
            },
            expires: Instant::now() + TTL,
        },
    );
    let selected = reader.project_history(request("p1", false), 100);
    assert_eq!(selected.points[0].value, Some(5.0));
    for (project, previous, created_at) in
        [("p2", false, 100), ("p1", true, 100), ("p1", false, 200)]
    {
        let other = reader.project_history(request(project, previous), created_at);
        assert_eq!(other.status, HistoryStatus::Unavailable);
        assert_eq!(other.points.len(), 0);
    }
    assert_eq!(reader.cache.lock().unwrap().len(), 1);
}
