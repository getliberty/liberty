//! Shared WebSocket client and test server fixture for presence tests.

use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use http::header::{AUTHORIZATION, COOKIE, HOST as HOST_HEADER};
use http::{HeaderValue, StatusCode};
use liberty_api::AdmissionGates;
use liberty_auth::{AccessGenerations, AnyOf, SessionAuthenticator, TokenAuthenticator};
use liberty_core::{AuthLimits, PresenceLimits};
use liberty_listen::PresenceHub;
use liberty_store::Store;
use liberty_testkit::{TestServer, builder_with_store, spawn_server};
use liberty_wire::presence::HEARTBEAT;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tokio::net::{TcpSocket, TcpStream};
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use crate::data::lake;
use crate::grants_write::fixture::session_for;

pub(super) const HOST: &str = lake::HOST;
pub(super) const SOCKET_D1: &str = "/v2022-06-30/socket/d1?tag=sanity.studio";
const WAIT: Duration = Duration::from_secs(5);

pub(super) struct PresenceEnv {
    pub(super) store: Store,
    pub(super) server: TestServer,
    pub(super) generations: AccessGenerations,
    pub(super) presence: PresenceHub,
    pub(super) gates: AdmissionGates,
}

impl PresenceEnv {
    pub(super) async fn new(
        pool: PgPoolOptions,
        connect: &PgConnectOptions,
        limits: PresenceLimits,
    ) -> Self {
        Self::with_http_limits(pool, connect, limits, &liberty_core::HttpLimits::DEFAULT).await
    }

    pub(super) async fn with_http_limits(
        pool: PgPoolOptions,
        connect: &PgConnectOptions,
        limits: PresenceLimits,
        http_limits: &liberty_core::HttpLimits,
    ) -> Self {
        let store = lake::store(pool, connect, &[]).await;
        let auth_limits = AuthLimits {
            access_pass_budget: Duration::from_secs(60),
            ..AuthLimits::DEFAULT
        };
        let generations = AccessGenerations::new(store.catalog().clone(), &auth_limits);
        let sessions = SessionAuthenticator::new(store.clone(), &auth_limits)
            .with_generations(generations.clone());
        let tokens = TokenAuthenticator::new(store.catalog().clone(), &auth_limits)
            .with_generations(generations.clone());
        let auth = Arc::new(AnyOf::new(sessions, tokens));
        let state = builder_with_store(store.clone())
            .auth(auth)
            .limits(*http_limits)
            .presence_limits(limits)
            .build()
            .unwrap();
        let presence = state.presence().clone();
        let gates = state.admission_gates();
        let server = spawn_server(state).await;
        Self {
            store,
            server,
            generations,
            presence,
            gates,
        }
    }

    pub(super) async fn session(&self, user: &str, role: &str) -> String {
        session_for(&self.store, user, role).await
    }
}

pub(super) struct WsClient {
    stream: WebSocketStream<MaybeTlsStream<TcpStream>>,
}

impl WsClient {
    pub(super) async fn try_connect(
        server: &TestServer,
        host: &str,
        path: &str,
        bearer: Option<&str>,
        cookie: Option<&str>,
    ) -> Result<Self, StatusCode> {
        let url = format!("ws://{}{path}", server.addr());
        let mut req = url.into_client_request().unwrap();
        req.headers_mut()
            .insert(HOST_HEADER, HeaderValue::from_str(host).unwrap());
        if let Some(token) = bearer {
            req.headers_mut().insert(
                AUTHORIZATION,
                HeaderValue::from_str(&format!("Bearer {token}")).unwrap(),
            );
        }
        if let Some(cookie_val) = cookie {
            req.headers_mut()
                .insert(COOKIE, HeaderValue::from_str(cookie_val).unwrap());
        }
        match tokio_tungstenite::connect_async(req).await {
            Ok((stream, _)) => Ok(Self { stream }),
            Err(tokio_tungstenite::tungstenite::Error::Http(resp)) => Err(resp.status()),
            Err(other) => panic!("unexpected WebSocket connect error: {other}"),
        }
    }

    pub(super) async fn connect(server: &TestServer, path: &str, bearer: Option<&str>) -> Self {
        Self::try_connect(server, HOST, path, bearer, None)
            .await
            .expect("WebSocket upgrade must succeed")
    }

    pub(super) async fn connect_small_recv_buf(
        server: &TestServer,
        path: &str,
        bearer: Option<&str>,
        recv_buf_bytes: u32,
    ) -> Self {
        let socket = TcpSocket::new_v4().unwrap();
        socket.set_recv_buffer_size(recv_buf_bytes).unwrap();
        let tcp = socket.connect(server.addr()).await.unwrap();
        let url = format!("ws://{}{path}", server.addr());
        let mut req = url.into_client_request().unwrap();
        req.headers_mut()
            .insert(HOST_HEADER, HeaderValue::from_str(HOST).unwrap());
        if let Some(token) = bearer {
            req.headers_mut().insert(
                AUTHORIZATION,
                HeaderValue::from_str(&format!("Bearer {token}")).unwrap(),
            );
        }
        let (stream, _) = tokio_tungstenite::client_async(req, MaybeTlsStream::Plain(tcp))
            .await
            .expect("small-buffer WebSocket upgrade must succeed");
        Self { stream }
    }

    pub(super) async fn send_ping(&mut self, payload: &[u8]) {
        self.stream
            .send(WsMessage::Ping(payload.to_vec().into()))
            .await
            .unwrap();
    }

    pub(super) async fn next_frame(
        &mut self,
        timeout: Duration,
    ) -> Option<Result<WsMessage, tokio_tungstenite::tungstenite::Error>> {
        tokio::time::timeout(timeout, self.stream.next())
            .await
            .expect("timed out waiting for WebSocket frame")
    }

    pub(super) async fn send_raw(&mut self, text: &str) {
        self.stream
            .send(WsMessage::Text(text.to_owned().into()))
            .await
            .unwrap();
    }

    pub(super) async fn send_rpc(&mut self, id: &str, method: &str, params: Value) {
        let mut params_obj = params.as_object().cloned().unwrap_or_default();
        params_obj.insert("apiVersion".to_owned(), json!("v1"));
        let msg = json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params_obj,
            "id": id,
        });
        self.stream
            .send(WsMessage::Text(msg.to_string().into()))
            .await
            .unwrap();
    }

    pub(super) async fn recv_json(&mut self) -> Value {
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            let frame = tokio::time::timeout(left, self.stream.next())
                .await
                .expect("timed out waiting for WebSocket JSON message")
                .expect("WebSocket closed before JSON message")
                .expect("WebSocket receive error");
            match frame {
                WsMessage::Text(text) if text.as_str() == HEARTBEAT => {}
                WsMessage::Text(text) => return serde_json::from_str(&text).unwrap(),
                WsMessage::Ping(p) => {
                    self.stream.send(WsMessage::Pong(p)).await.unwrap();
                }
                WsMessage::Pong(_) => {}
                other => panic!("expected text frame, got {other:?}"),
            }
        }
    }

    pub(super) async fn recv_close_code(&mut self) -> Option<u16> {
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            let next = tokio::time::timeout(left, self.stream.next())
                .await
                .expect("timed out waiting for WebSocket close");
            match next {
                Some(Ok(WsMessage::Close(Some(frame)))) => return Some(frame.code.into()),
                Some(Ok(WsMessage::Close(None)) | Err(_)) | None => return None,
                Some(Ok(WsMessage::Text(_) | WsMessage::Ping(_) | WsMessage::Pong(_))) => {}
                Some(Ok(other)) => panic!("unexpected frame waiting for close: {other:?}"),
            }
        }
    }

    pub(super) async fn close(mut self) {
        self.stream.close(None).await.unwrap();
    }
}
