//! Whether something listens on a TCP address: how a run waits for the
//! server it started, and refuses to start one where another already runs.

use std::net::SocketAddr;
use std::time::Duration;

use tokio::net::TcpStream;

/// How long one probe waits for a connection.
const PROBE_INTERVAL: Duration = Duration::from_millis(500);

/// Whether a connection to `addr` succeeds within [`PROBE_INTERVAL`].
pub(crate) async fn listening(addr: SocketAddr) -> bool {
    tokio::time::timeout(PROBE_INTERVAL, TcpStream::connect(addr))
        .await
        .is_ok_and(|connected| connected.is_ok())
}
