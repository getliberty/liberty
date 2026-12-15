//! Capture local HTTP exports for decoding by the caller. The collector
//! can answer immediately or hold requests open to exercise timeouts.

use std::net::{SocketAddr, TcpListener};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::TcpStream;
use tokio::sync::{oneshot, watch};
use tokio::task::JoinSet;

/// One export as it arrived.
#[derive(Debug, Clone)]
pub struct HttpExport {
    /// The request line, lowercased (`post /v1/traces http/1.1`).
    pub request_line: String,
    /// The header lines, lowercased.
    pub headers: Vec<String>,
    /// The protobuf body.
    pub body: Vec<u8>,
}

impl HttpExport {
    fn is(&self, path: &str) -> bool {
        self.request_line.starts_with(&format!("post {path} "))
    }
}

/// A collector on a local port.
#[derive(Debug)]
pub struct HttpCollector {
    /// Where it listens.
    addr: SocketAddr,
    exports: Arc<Mutex<Vec<HttpExport>>>,
    release: watch::Sender<bool>,
    stop: Option<oneshot::Sender<()>>,
    worker: Option<thread::JoinHandle<()>>,
}

impl Drop for HttpCollector {
    fn drop(&mut self) {
        // Closing the channel also wakes an accept loop with no clients.
        self.stop = None;
        if let Some(worker) = self.worker.take()
            && let Err(failure) = worker.join()
            && !thread::panicking()
        {
            std::panic::resume_unwind(failure);
        }
    }
}

impl HttpCollector {
    /// A collector that answers every export with 200.
    pub fn answering() -> Self {
        Self::start(true)
    }

    /// A collector that reads each export and never answers it, until
    /// [`release`](Self::release).
    pub fn black_hole() -> Self {
        Self::start(false)
    }

    /// `http://<addr>`.
    pub fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    fn start(answer: bool) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("local HTTP export");
        let addr = listener.local_addr().expect("local HTTP export");
        let exports = Arc::new(Mutex::new(Vec::new()));
        listener
            .set_nonblocking(true)
            .expect("configure collector listener");
        let (stop, closed) = oneshot::channel();
        let (release, released) = watch::channel(false);
        let kept = Arc::clone(&exports);
        // The SDK can block the caller during synchronous shutdown. Keep
        // collection independent of the test runtime until its final flush.
        let worker = thread::spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_io()
                .build()
                .expect("collector runtime")
                .block_on(collect(
                    listener,
                    kept,
                    (!answer).then_some(released),
                    closed,
                ));
        });
        Self {
            addr,
            exports,
            release,
            stop: Some(stop),
            worker: Some(worker),
        }
    }

    /// Waits until an export to `path` has arrived (for a black hole: is
    /// in flight, unanswered), for at most `within`.
    pub async fn arrived(&self, path: &str, within: Duration) {
        let deadline = tokio::time::Instant::now() + within;
        while !self
            .exports
            .lock()
            .expect("collector lock")
            .iter()
            .any(|export| export.is(path))
        {
            assert!(
                tokio::time::Instant::now() < deadline,
                "no export to {path} within {within:?}"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// A black hole closes every connection it holds, and each later one
    /// once its export is read: their exports fail at once.
    pub fn release(&self) {
        self.release.send_replace(true);
    }

    /// Every export so far.
    pub fn exports(&self) -> Vec<HttpExport> {
        self.exports.lock().expect("collector lock").clone()
    }

    /// The exports posted to `path`.
    pub fn posted_to(&self, path: &str) -> Vec<HttpExport> {
        self.exports
            .lock()
            .expect("collector lock")
            .iter()
            .filter(|export| export.is(path))
            .cloned()
            .collect()
    }
}

async fn collect(
    listener: TcpListener,
    kept: Arc<Mutex<Vec<HttpExport>>>,
    release: Option<watch::Receiver<bool>>,
    mut closed: oneshot::Receiver<()>,
) {
    let listener = tokio::net::TcpListener::from_std(listener).expect("register collector");
    let mut clients = JoinSet::new();
    loop {
        tokio::select! {
            biased;
            _ = &mut closed => break,
            Some(result) = clients.join_next(), if !clients.is_empty() => {
                result.expect("collector connection failed");
            }
            accepted = listener.accept() => {
                let (stream, _) = accepted.expect("accept export connection");
                clients.spawn(serve(stream, Arc::clone(&kept), release.clone()));
            }
        }
    }
    clients.abort_all();
    while let Some(result) = clients.join_next().await {
        if let Err(error) = result {
            assert!(error.is_cancelled(), "collector connection failed: {error}");
        }
    }
}

/// Answer each export, or hold the first request until released.
async fn serve(
    stream: TcpStream,
    kept: Arc<Mutex<Vec<HttpExport>>>,
    release: Option<watch::Receiver<bool>>,
) {
    let mut reader = BufReader::new(stream);
    while let Some(export) = read_export(&mut reader).await {
        kept.lock().expect("collector lock").push(export);
        if let Some(mut released) = release {
            released
                .wait_for(|done| *done)
                .await
                .expect("collector release channel");
            return;
        }
        reader
            .get_mut()
            .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n")
            .await
            .expect("answer export");
    }
}

/// The next request on `reader`; `None` once the client closed it.
async fn read_export(reader: &mut BufReader<TcpStream>) -> Option<HttpExport> {
    let mut request_line = String::new();
    if reader
        .read_line(&mut request_line)
        .await
        .expect("read export request line")
        == 0
    {
        return None;
    }
    let mut headers = Vec::new();
    loop {
        let mut line = String::new();
        reader
            .read_line(&mut line)
            .await
            .expect("local HTTP export");
        let line = line.trim_end().to_ascii_lowercase();
        if line.is_empty() {
            break;
        }
        headers.push(line);
    }
    let length = headers
        .iter()
        .find_map(|line| line.strip_prefix("content-length: "))
        .map_or(0, |length| {
            length.parse::<usize>().expect("local HTTP export")
        });
    let mut body = vec![0; length];
    reader
        .read_exact(&mut body)
        .await
        .expect("local HTTP export");
    Some(HttpExport {
        request_line: request_line.trim_end().to_ascii_lowercase(),
        headers,
        body,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpStream as Client;

    #[test]
    fn dropping_collector_closes_idle_connections_and_releases_captured_exports() {
        let collector = HttpCollector::answering();
        let exports = Arc::downgrade(&collector.exports);
        let mut client = Client::connect(collector.addr).expect("connect to collector");
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("bound test reads");
        client
            .write_all(b"POST /v1/logs HTTP/1.1\r\ncontent-length: 0\r\n\r\n")
            .expect("submit export");
        let mut reader = BufReader::new(client);
        let mut response = String::new();
        while !response.ends_with("\r\n\r\n") {
            assert_ne!(reader.read_line(&mut response).expect("read response"), 0);
        }
        assert_eq!(collector.exports().len(), 1);
        drop(collector);
        assert!(exports.upgrade().is_none(), "collector worker still alive");
        assert_eq!(reader.read(&mut [0]).expect("read EOF"), 0);
    }
}
