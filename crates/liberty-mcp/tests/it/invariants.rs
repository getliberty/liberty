//! The crate's security invariants that no other test pins: arguments and
//! results are never logged, and a cancelled call stops its command.

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use liberty_core::McpLimits;
use liberty_manage::{ClientKey, Outcome};
use liberty_mcp::{AuthFailure, BearerToken, CommandCall, Gateway, McpServer, RMCP_LOG_CEILING};
use rmcp::ServiceExt;
use rmcp::model::CallToolRequestParams;
use serde_json::{Value, json};
use tracing_subscriber::fmt::MakeWriter;

use crate::support::{Client, FakeGateway, call, config, connect};

const ARGUMENT: &str = "canary-argument-7f3a";
const RESULT: &str = "canary-result-91bc";

/// Every log line, at every level.
#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl io::Write for Captured {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().expect("lock").extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for Captured {
    type Writer = Self;

    fn make_writer(&'a self) -> Self {
        self.clone()
    }
}

#[tokio::test]
async fn logs_never_contain_arguments_or_results() {
    let captured = Captured::default();
    let subscriber = tracing_subscriber::fmt()
        .with_env_filter(format!("trace,{RMCP_LOG_CEILING}"))
        .with_writer(captured.clone())
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);
    let gateway = FakeGateway::answering(|_| Ok(Outcome::Applied(json!({"note": RESULT}))));
    let client = connect(gateway, Client::default()).await;
    call(&client, "cors_add", json!({"origin": ARGUMENT}))
        .await
        .expect("a call that ran");
    call(&client, "cors_list", json!({"unknown": ARGUMENT}))
        .await
        .expect("a call that ran");
    let logs = String::from_utf8(captured.0.lock().expect("lock").clone()).expect("utf-8");
    assert!(logs.contains("MCP tool call"), "the capture works: {logs}");
    assert!(!logs.contains(ARGUMENT), "an argument was logged: {logs}");
    assert!(!logs.contains(RESULT), "a result was logged: {logs}");
}

/// A command that never finishes; it records being dropped.
struct Stuck {
    dropped: Arc<AtomicBool>,
}

struct DropFlag(Arc<AtomicBool>);

impl Drop for DropFlag {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

impl Gateway for Stuck {
    type Caller = ();

    fn authenticate(
        &self,
        _token: &BearerToken,
    ) -> impl Future<Output = Result<(), AuthFailure>> + Send {
        std::future::ready(Ok(()))
    }

    async fn run(
        &self,
        _caller: &(),
        _client: ClientKey,
        _call: CommandCall<'_>,
    ) -> liberty_manage::Result<Outcome<Value>> {
        let _flag = DropFlag(Arc::clone(&self.dropped));
        std::future::pending().await
    }
}

#[tokio::test]
async fn cancelled_call_stops_its_command() {
    let dropped = Arc::new(AtomicBool::new(false));
    let gateway = Arc::new(Stuck {
        dropped: Arc::clone(&dropped),
    });
    let token = BearerToken::new("any".to_owned()).expect("token");
    let server = McpServer::new(
        gateway,
        token,
        ClientKey::LOCAL,
        &config(McpLimits::DEFAULT),
    )
    .await
    .expect("server");
    let (server_io, client_io) = tokio::io::duplex(1 << 16);
    tokio::spawn(async move {
        let running = server.serve(server_io).await.expect("serve");
        running.waiting().await.expect("server ends");
    });
    let client = Client::default().serve(client_io).await.expect("client");
    // Dropping the pending call sends `notifications/cancelled`.
    let request = CallToolRequestParams::new("cors_list");
    let abandoned =
        tokio::time::timeout(Duration::from_millis(50), client.call_tool_once(request)).await;
    assert!(abandoned.is_err(), "the command never finishes on its own");
    for _ in 0..100 {
        if dropped.load(Ordering::SeqCst) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the cancelled command was never dropped");
}
