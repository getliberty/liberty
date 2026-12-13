//! A listener event records its delivery lag from the commit.

use std::time::Duration;

use liberty_core::telemetry::Histogram;
use liberty_testkit::Instrument;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::data::lake::{ADMIN, HOST};
use crate::telemetry_query::capture::observed_server;

/// Long enough for the sequencer to publish the commit.
const WAIT: Duration = Duration::from_secs(10);

const MUTATE: &str = "/v2025-02-19/data/mutate/d1";

#[sqlx::test]
async fn listener_events_record_their_delivery_lag(pool: PgPoolOptions, connect: PgConnectOptions) {
    let (server, _store, recorder) = observed_server(pool, &connect, &[]).await;
    let listen = "/v2021-06-07/data/listen/d1?query=*";
    let mut stream = server.open_stream(HOST, listen, &[ADMIN]).await;
    assert_eq!(stream.status, 200);
    let welcome = stream.next_event(WAIT).await.unwrap();
    assert!(welcome.starts_with("event: welcome"), "{welcome}");
    let lag = Instrument::Histogram(Histogram::ListenDeliveryLag);
    assert_eq!(recorder.of(lag), []);
    let create = r#"{"mutations":[{"create":{"_id":"a","_type":"post"}}]}"#;
    let headers = [ADMIN, ("content-type", "application/json")];
    assert_eq!(
        server
            .send("POST", HOST, MUTATE, &headers, create)
            .await
            .status,
        200
    );
    loop {
        let block = stream
            .next_event(WAIT)
            .await
            .expect("the stream stays open");
        if block.starts_with("event: mutation") {
            break;
        }
    }
    drop(stream);
    server.shutdown().await;

    let lags = recorder.of(lag);
    assert_eq!(lags.len(), 1, "{lags:?}");
    assert_eq!(lags[0].attributes, []);
    assert!(
        (0.0..WAIT.as_secs_f64()).contains(&lags[0].value),
        "{lags:?}"
    );
}
