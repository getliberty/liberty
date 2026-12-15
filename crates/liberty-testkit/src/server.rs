//! Runs the Liberty router on an ephemeral local port for the lifetime of a test.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use liberty_api::{AppState, Transport, serve};
use tokio::net::TcpListener;
use tokio::sync::Notify;
use tokio::task::JoinHandle;

/// How long [`TestServer::shutdown`] waits for open connections to close.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(5);

/// A running server; it shuts down gracefully when dropped.
#[derive(Debug)]
pub struct TestServer {
    /// `http://127.0.0.1:<port>` (`https://` over TLS), the address the
    /// server really listens on.
    pub base_url: String,
    pub(crate) addr: SocketAddr,
    shutdown: Arc<Notify>,
    serving: Option<JoinHandle<()>>,
}

/// Binds `127.0.0.1:0` and serves the router for `state` over plain HTTP.
pub async fn spawn_server(state: AppState) -> TestServer {
    spawn_server_over(state, Transport::Plain).await
}

/// [`spawn_server`] over `transport` (TLS with a test certificate).
pub async fn spawn_server_over(state: AppState, transport: Transport) -> TestServer {
    let scheme = transport.scheme();
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind an ephemeral local port");
    let addr = listener.local_addr().expect("read the bound address");
    let shutdown = Arc::new(Notify::new());
    let signal = Arc::clone(&shutdown);
    let serving = tokio::spawn(async move {
        serve(listener, transport, state, async move {
            signal.notified().await;
        })
        .await
        .expect("test server failed");
    });
    TestServer {
        base_url: format!("{scheme}://{addr}"),
        addr,
        shutdown,
        serving: Some(serving),
    }
}

impl TestServer {
    /// The address the server listens on.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Stops accepting connections and waits until every open connection
    /// has closed (graceful shutdown). Panics after 5 s: a connection, or a
    /// response stream, outlived its client.
    pub async fn shutdown(mut self) {
        self.shutdown.notify_one();
        let serving = self.serving.take().expect("the server is running");
        tokio::time::timeout(SHUTDOWN_GRACE, serving)
            .await
            .expect("every connection closes once its client is gone")
            .expect("the server task finishes cleanly");
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        // Stores a permit when the server is not waiting yet; a no-op once
        // it stopped.
        self.shutdown.notify_one();
    }
}
