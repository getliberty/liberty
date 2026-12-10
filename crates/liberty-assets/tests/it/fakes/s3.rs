//! [`FakeS3`]: an in-process S3 endpoint for what `RustFS` never does,
//! plain HTTP/1.1 on a loopback port. One request parser and one server
//! task, aborted when the fake drops, so no connection outlives its test.
//!
//! - [`Answer::EmptyOk`]: every request gets `200` with an `ETag` and an
//!   empty body (a `PUT` succeeds; a bulk delete or a listing gets no body
//!   to read), one request per connection.
//! - [`Answer::StallReads`]: writes are answered (`PUT`, and the bulk
//!   delete `POST ?delete` with its XML result: what a store's connect
//!   probe sends), and every `GET` is held open without an answer; how long
//!   each stayed open before the client gave up is recorded ([`FakeS3::held`]).

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use liberty_assets::{BlobConfig, ObjectStoreBlobs};
use liberty_core::BlobTransportLimits;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

/// How the fake answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Answer {
    /// `200`, empty body, connection closed.
    EmptyOk,
    /// Writes answered, reads held open.
    StallReads,
}

/// A running fake; its server task stops when this is dropped.
pub(crate) struct FakeS3 {
    port: u16,
    held: Arc<Mutex<Vec<Duration>>>,
    server: JoinHandle<()>,
}

impl FakeS3 {
    /// The bucket its URL names.
    pub(crate) const BUCKET: &str = "fake-bucket";

    pub(crate) async fn start(answer: Answer) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind a loopback port");
        let port = listener.local_addr().expect("bound address").port();
        let held = Arc::<Mutex<Vec<Duration>>>::default();
        let record = Arc::clone(&held);
        let server = tokio::spawn(async move {
            loop {
                let (connection, _) = listener.accept().await.expect("accept");
                tokio::spawn(serve(connection, answer, Arc::clone(&record)));
            }
        });
        Self { port, held, server }
    }

    pub(crate) fn url(&self) -> String {
        format!(
            "s3://{}?endpoint=http://127.0.0.1:{}&allow_http=true&region=us-east-1",
            Self::BUCKET,
            self.port
        )
    }

    pub(crate) fn config(&self) -> BlobConfig {
        BlobConfig::from_url(&self.url()).expect("s3 URL")
    }

    pub(crate) async fn connect(&self, limits: BlobTransportLimits) -> ObjectStoreBlobs {
        self.config().connect(limits).await.expect("probe answered")
    }

    /// How long each held read stayed open ([`Answer::StallReads`]).
    pub(crate) fn held(&self) -> Vec<Duration> {
        self.held.lock().expect("lock").clone()
    }
}

impl Drop for FakeS3 {
    fn drop(&mut self) {
        self.server.abort();
    }
}

/// Answers the requests of one connection until the client closes it.
async fn serve(mut connection: TcpStream, answer: Answer, held: Arc<Mutex<Vec<Duration>>>) {
    while let Some((method, body)) = read_request(&mut connection).await {
        let reply = match (answer, method.as_str()) {
            (Answer::EmptyOk, _) => {
                let head = "HTTP/1.1 200 OK\r\netag: \"0\"\r\ncontent-length: 0\r\n\
                            connection: close\r\n\r\n";
                connection.write_all(head.as_bytes()).await.expect("reply");
                return;
            }
            (Answer::StallReads, "GET") => {
                let since = Instant::now();
                let mut rest = [0_u8; 1024];
                while connection.read(&mut rest).await.is_ok_and(|n| n > 0) {}
                held.lock().expect("lock").push(since.elapsed());
                return;
            }
            (Answer::StallReads, "POST") => deleted(&body),
            (Answer::StallReads, _) => String::new(),
        };
        let head = format!(
            "HTTP/1.1 200 OK\r\netag: \"0\"\r\ncontent-length: {}\r\n\r\n",
            reply.len()
        );
        connection.write_all(head.as_bytes()).await.expect("reply");
        connection.write_all(reply.as_bytes()).await.expect("reply");
    }
}

/// The `DeleteResult` of a bulk delete naming its first key.
fn deleted(request: &str) -> String {
    let key = request
        .split_once("<Key>")
        .and_then(|(_, rest)| rest.split_once("</Key>"))
        .map_or("", |(key, _)| key);
    format!("<DeleteResult><Deleted><Key>{key}</Key></Deleted></DeleteResult>")
}

/// Reads one request (head and `content-length` body): its method and
/// body, or `None` when the client closed the connection. The client
/// sends no chunked bodies, so no `content-length` means no body.
async fn read_request(connection: &mut TcpStream) -> Option<(String, String)> {
    let mut data = Vec::new();
    let mut chunk = [0_u8; 4096];
    let head_end = loop {
        if let Some(at) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            break at + 4;
        }
        let read = connection.read(&mut chunk).await.ok().filter(|n| *n > 0)?;
        data.extend_from_slice(&chunk[..read]);
    };
    let head = String::from_utf8_lossy(&data[..head_end]).to_ascii_lowercase();
    let length: usize = head
        .lines()
        .find_map(|line| line.strip_prefix("content-length:"))
        .map_or(0, |value| value.trim().parse().expect("content-length"));
    while data.len() < head_end + length {
        let read = connection.read(&mut chunk).await.ok().filter(|n| *n > 0)?;
        data.extend_from_slice(&chunk[..read]);
    }
    let method = head.split(' ').next()?.to_ascii_uppercase();
    Some((
        method,
        String::from_utf8_lossy(&data[head_end..]).into_owned(),
    ))
}
