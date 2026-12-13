//! `min_response_rate` alone (review R5 round 4): with a stall limit far
//! longer than the test, an HTTP/2 client reading steadily below the rate
//! loses that response (its stream is reset) and keeps its connection; with
//! the rate disabled the same client keeps reading. An HTTP/1 client
//! reading below the rate loses its connection (one response at a time).

use std::num::NonZeroU64;
use std::time::Duration;

use h2::client::SendRequest;
use http::StatusCode;
use liberty_core::{HttpLimits, MinDataRate, MinResponseRate};
use liberty_testkit::TEST_LIMITS;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tokio::io::AsyncReadExt;
use tokio::time::Instant;

use super::stall::{
    BIG, MANY, RATE, WAIT, big_path, get, get_http1, http2, read_rest, text_server,
};

/// No stall rule fires during a test.
const NEVER: Duration = Duration::from_secs(600);

/// The client's window per stream: the rate's credit is about this.
const WINDOW: u32 = 64 << 10;

/// What the client reads per second: an eighth of the rate.
const READ_PER_SECOND: u64 = RATE.bytes_per_second.get() / 8;

/// How long the client reads when no reset comes.
const READ_FOR: Duration = Duration::from_secs(3);

fn limits(rate: MinResponseRate) -> HttpLimits {
    HttpLimits {
        response_write_stall: NEVER,
        min_response_rate: rate,
        ..TEST_LIMITS
    }
}

/// Reads a large response at [`READ_PER_SECOND`] for up to `until`: what
/// was read, and the error that ended the stream early, if one did.
async fn read_slowly(
    client: &mut SendRequest<axum::body::Bytes>,
    until: Duration,
) -> (usize, Option<h2::Error>) {
    let (response, _) = client.send_request(get(&big_path(4)), true).unwrap();
    let response = tokio::time::timeout(WAIT, response).await.unwrap().unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let mut body = response.into_body();
    let started = Instant::now();
    let mut received = 0;
    while started.elapsed() < until {
        match body.data().await {
            Some(Ok(data)) => {
                received += data.len();
                let micros = data.len() as u64 * 1_000_000 / READ_PER_SECOND;
                tokio::time::sleep(Duration::from_micros(micros)).await;
                body.flow_control().release_capacity(data.len()).unwrap();
            }
            Some(Err(error)) => return (received, Some(error)),
            None => panic!("the response ended after {received} bytes"),
        }
    }
    (received, None)
}

/// `/health` on `client` answers 200: the connection is still served.
async fn healthy(client: &mut SendRequest<axum::body::Bytes>) {
    let (response, _) = client.send_request(get("/health"), true).unwrap();
    let response = tokio::time::timeout(WAIT, response).await.unwrap().unwrap();
    assert_eq!(response.status(), StatusCode::OK);
}

#[sqlx::test]
async fn a_stream_read_below_the_rate_is_reset_alone(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let limits = limits(MinResponseRate::Enforced(RATE));
    let server = text_server(pool, connect, BIG, &limits).await;
    let (mut client, driver) = http2(&server, WINDOW).await;
    let (received, error) = read_slowly(&mut client, WAIT).await;
    let error = error.unwrap_or_else(|| panic!("not reset after {received} bytes"));
    assert!(error.is_reset(), "{error}");
    // The connection, and other streams on it, are unharmed.
    healthy(&mut client).await;
    assert!(!driver.is_finished());
}

#[sqlx::test]
async fn without_the_rate_the_same_reader_keeps_its_stream(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = text_server(pool, connect, BIG, &limits(MinResponseRate::Disabled)).await;
    let (mut client, driver) = http2(&server, WINDOW).await;
    let (received, error) = read_slowly(&mut client, READ_FOR).await;
    assert!(error.is_none(), "{error:?} after {received} bytes");
    assert!(received > 0);
    healthy(&mut client).await;
    assert!(!driver.is_finished());
}

#[sqlx::test]
async fn an_http1_response_read_below_the_rate_is_ended(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    // HTTP/1's credit is the kernel's socket buffers (megabytes): a higher
    // rate spends it within the test.
    let rate = MinDataRate {
        bytes_per_second: NonZeroU64::new(1 << 20).unwrap(),
        ..RATE
    };
    let server = text_server(pool, connect, BIG, &limits(MinResponseRate::Enforced(rate))).await;
    let mut stream = get_http1(&server, &big_path(MANY)).await;
    // Read slowly past the point the rate is spent, then fast: data the
    // kernel already holds still arrives after the server closes, but not
    // the rest of the response.
    let until = Instant::now() + READ_FOR * 2;
    let mut received = 0;
    let mut chunk = vec![0_u8; 4 << 10];
    while Instant::now() < until {
        match stream.read(&mut chunk).await {
            Ok(0) => break,
            Err(error) => {
                assert_eq!(error.kind(), std::io::ErrorKind::ConnectionReset, "{error}");
                break;
            }
            Ok(read) => {
                received += read;
                let micros = read as u64 * 1_000_000 / READ_PER_SECOND;
                tokio::time::sleep(Duration::from_micros(micros)).await;
            }
        }
    }
    received += read_rest(&mut stream).await;
    assert!(
        received < BIG * MANY,
        "the whole response arrived: {received}"
    );
}
