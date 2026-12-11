//! A fake gateway that records every call, and an in-memory MCP client.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use liberty_core::{Limits, McpLimits};
use liberty_manage::{ClientKey, CommandName, Confirm, Mode, Outcome, catalog};
use liberty_mcp::{
    AuthFailure, BearerToken, CommandCall, Gateway, McpConfig, McpServer, RequestStateKey,
};
use rmcp::model::{
    CallToolRequestParams, CallToolResult, ClientCapabilities, ClientConfig, ElicitRequestParams,
    ElicitResult, ElicitationAction, ProtocolVersion,
};
use rmcp::service::{
    ClientLifecycleMode, ClientServiceExt, MaybeSendFuture, RequestContext, RunningService,
};
use rmcp::{ClientHandler, ErrorData, RoleClient, ServiceExt};
use serde_json::{Value, json};

/// What the fake gateway saw of one call.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Seen {
    pub(crate) name: &'static str,
    pub(crate) input: Value,
    pub(crate) mode: Mode,
    pub(crate) confirm: Option<Confirm>,
}

type Answer = dyn Fn(&CommandCall<'_>) -> liberty_manage::Result<Outcome<Value>> + Send + Sync;

/// A gateway that accepts the token `good` as `robot-1` and `other` as
/// `robot-2`, records calls and answers with `answer`.
pub(crate) struct FakeGateway {
    pub(crate) seen: Mutex<Vec<Seen>>,
    pub(crate) revoked: AtomicBool,
    answer: Box<Answer>,
}

impl FakeGateway {
    pub(crate) fn answering(
        answer: impl Fn(&CommandCall<'_>) -> liberty_manage::Result<Outcome<Value>>
        + Send
        + Sync
        + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            seen: Mutex::new(Vec::new()),
            revoked: AtomicBool::new(false),
            answer: Box::new(answer),
        })
    }

    pub(crate) fn ok() -> Arc<Self> {
        Self::answering(|_| Ok(Outcome::Applied(json!({"ok": true}))))
    }

    pub(crate) fn seen(&self) -> Vec<Seen> {
        self.seen.lock().expect("lock").clone()
    }

    /// The confirmation of every call, in order.
    pub(crate) fn confirms(&self) -> Vec<Option<Confirm>> {
        self.seen().into_iter().map(|seen| seen.confirm).collect()
    }
}

impl Gateway for FakeGateway {
    type Caller = String;

    fn authenticate(
        &self,
        token: &BearerToken,
    ) -> impl Future<Output = Result<String, AuthFailure>> + Send {
        let caller = match token.expose() {
            "good" => Some("robot-1"),
            "other" => Some("robot-2"),
            _ => None,
        };
        let revoked = self.revoked.load(Ordering::SeqCst);
        std::future::ready(match (token.expose(), caller) {
            ("busy", _) => Err(AuthFailure::Busy),
            ("broken", _) => Err(AuthFailure::Unavailable("the store is down".into())),
            (_, Some(caller)) if !revoked => Ok(caller.to_owned()),
            _ => Err(AuthFailure::Refused),
        })
    }

    fn run(
        &self,
        _caller: &String,
        _client: ClientKey,
        call: CommandCall<'_>,
    ) -> impl Future<Output = liberty_manage::Result<Outcome<Value>>> + Send {
        self.seen.lock().expect("lock").push(Seen {
            name: call.name.as_str(),
            input: call.input.clone(),
            mode: call.mode,
            confirm: call.confirm.cloned(),
        });
        std::future::ready((self.answer)(&call))
    }
}

/// The catalog row named `name`.
pub(crate) fn command(name: &str) -> CommandName {
    catalog()
        .iter()
        .find(|entry| entry.name().as_str() == name)
        .unwrap_or_else(|| panic!("no catalog row {name}"))
        .name()
}

/// A test client: elicitation answered with `answer`, or none at all.
#[derive(Clone, Default)]
pub(crate) struct Client {
    pub(crate) answer: Option<ElicitResult>,
    /// Every question the person was asked.
    pub(crate) asked: Arc<Mutex<Vec<String>>>,
    /// Revoked while the person is being asked.
    pub(crate) revoke: Option<Arc<FakeGateway>>,
    /// The protocol it speaks; 2025-11-25 (sessions) when `None`.
    pub(crate) protocol: Option<ProtocolVersion>,
}

impl Client {
    pub(crate) fn answering(answer: ElicitResult) -> Self {
        Self {
            answer: Some(answer),
            ..Self::default()
        }
    }
}

impl ClientHandler for Client {
    fn get_info(&self) -> ClientConfig {
        let mut capabilities = ClientCapabilities::default();
        if self.answer.is_some() {
            capabilities = ClientCapabilities::builder().enable_elicitation().build();
        }
        ClientConfig::new(capabilities, rmcp::model::Implementation::new("test", "0"))
            .with_protocol_version(
                self.protocol
                    .clone()
                    .unwrap_or(ProtocolVersion::V_2025_11_25),
            )
    }

    fn create_elicitation(
        &self,
        request: ElicitRequestParams,
        _context: RequestContext<RoleClient>,
    ) -> impl Future<Output = Result<ElicitResult, ErrorData>> + MaybeSendFuture + '_ {
        if let ElicitRequestParams::FormElicitationParams { message, .. } = request {
            self.asked.lock().expect("lock").push(message);
        }
        if let Some(gateway) = &self.revoke {
            gateway.revoked.store(true, Ordering::SeqCst);
        }
        std::future::ready(Ok(self
            .answer
            .clone()
            .expect("elicitation was not advertised")))
    }
}

/// An answer that accepts with `confirm` typed.
pub(crate) fn typed(confirm: &str) -> ElicitResult {
    ElicitResult::new(ElicitationAction::Accept).with_content(json!({"confirm": confirm}))
}

/// A connected client of a server over `gateway`.
pub(crate) async fn connect(
    gateway: Arc<FakeGateway>,
    client: Client,
) -> RunningService<RoleClient, Client> {
    connect_with(gateway, client, McpLimits::DEFAULT).await
}

pub(crate) async fn connect_with(
    gateway: Arc<FakeGateway>,
    client: Client,
    limits: McpLimits,
) -> RunningService<RoleClient, Client> {
    connect_configured(gateway, client, config(limits)).await
}

pub(crate) async fn connect_configured(
    gateway: Arc<FakeGateway>,
    client: Client,
    config: McpConfig,
) -> RunningService<RoleClient, Client> {
    let token = BearerToken::new("good".to_owned()).expect("token");
    let server = McpServer::new(gateway, token, ClientKey::LOCAL, &config)
        .await
        .expect("server");
    let (server_io, client_io) = tokio::io::duplex(1 << 20);
    tokio::spawn(async move {
        let running = server.serve(server_io).await.expect("serve");
        running.waiting().await.expect("server ends");
    });
    match client.protocol.clone() {
        // 2026-07-28 has no `initialize`: the client discovers the server.
        Some(version) => client
            .serve_with_lifecycle(
                client_io,
                ClientLifecycleMode::Discover {
                    preferred_versions: vec![version],
                },
            )
            .await
            .expect("client"),
        None => client.serve(client_io).await.expect("client"),
    }
}

/// A server configuration with `mcp` and a fixed test key; a GraphQL
/// specification as large as `mcp` carries.
pub(crate) fn config(mcp: McpLimits) -> McpConfig {
    let mut limits = Limits {
        mcp,
        ..Limits::DEFAULT
    };
    limits.graphql.max_spec_bytes = mcp
        .max_request_bytes
        .saturating_sub(McpLimits::ENVELOPE_BYTES);
    McpConfig::new(&limits, RequestStateKey::new([7; 32])).expect("checked limits")
}

/// Calls `tool` with `arguments`.
pub(crate) async fn call(
    client: &RunningService<RoleClient, Client>,
    tool: impl Into<std::borrow::Cow<'static, str>>,
    arguments: Value,
) -> Result<CallToolResult, rmcp::ServiceError> {
    let Value::Object(arguments) = arguments else {
        panic!("arguments must be an object")
    };
    client
        .call_tool(CallToolRequestParams::new(tool).with_arguments(arguments))
        .await
}

/// The code a text-only tool error starts with (`<code>: <message>`).
pub(crate) fn error_code(result: &CallToolResult) -> String {
    assert_eq!(result.is_error, Some(true), "not a tool error: {result:?}");
    assert!(
        result.structured_content.is_none(),
        "a tool error carries no structuredContent"
    );
    let text = &result.content[0].as_text().expect("text").text;
    text.split_once(": ").expect("code: message").0.to_owned()
}
