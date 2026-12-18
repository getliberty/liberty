//! Sending one planned request to the run's server and reading what the
//! verdict needs: the status and, for an error, the body's `error.type`
//! and the types of its `error.items`.
//! A stream's body is never read: its head is the answer.

use std::net::SocketAddr;
use std::time::Duration;

use http_body_util::{BodyExt as _, Full, Limited};
use hyper::Request as HttpRequest;
use hyper::body::Bytes;
use hyper::header::{AUTHORIZATION, HOST};
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::TokioExecutor;
use liberty_wire::hosts::LOCAL_API_SUFFIX;

use super::plan::Request;
use super::verdict::{Answer, AnswerBody};
use crate::harness::Traceparent;
use crate::suites::client_unit::record::canned::typed_error;
use crate::suites::client_unit::route::Kind;

/// How long the server has for a response head.
const HEAD_TIMEOUT: Duration = Duration::from_secs(10);
/// How long it has for an error body, and how much of it is read.
const BODY_TIMEOUT: Duration = Duration::from_secs(5);
const BODY_LIMIT: usize = 64 * 1024;
/// The W3C header the server's request span continues.
const TRACEPARENT: &str = "traceparent";

/// A client for the run's server on `addr`.
#[derive(Clone)]
pub(in crate::suites::client_unit) struct Sender {
    client: Client<HttpConnector, Full<Bytes>>,
    addr: SocketAddr,
    /// `Bearer <dev token>`.
    authorization: String,
}

impl Sender {
    pub(in crate::suites::client_unit) fn new(addr: SocketAddr, token: &str) -> Self {
        Self {
            client: Client::builder(TokioExecutor::new()).build_http(),
            addr,
            authorization: format!("Bearer {token}"),
        }
    }

    /// Sends `request` with the dev token and `trace` as its `traceparent`,
    /// to the host of its scratch project (or the global host).
    pub(in crate::suites::client_unit) async fn send(
        &self,
        request: &Request,
        trace: &Traceparent,
    ) -> Answer {
        match self.exchange(request, trace).await {
            Ok(answer) => answer,
            Err(why) => Answer::None(why),
        }
    }

    async fn exchange(&self, request: &Request, trace: &Traceparent) -> Result<Answer, String> {
        let host = match &request.project {
            Some(project) => format!("{project}.{LOCAL_API_SUFFIX}"),
            None => LOCAL_API_SUFFIX.to_owned(),
        };
        let mut builder = HttpRequest::builder()
            .method(request.fixture.method.as_str())
            .uri(format!("http://{}{}", self.addr, request.path_and_query))
            .header(HOST, host)
            .header(AUTHORIZATION, &self.authorization)
            .header(TRACEPARENT, trace.header());
        for (name, value) in &request.headers {
            builder = builder.header(name, value);
        }
        let body = Full::new(request.body.clone().map_or_else(Bytes::new, Bytes::from));
        let http = builder
            .body(body)
            .map_err(|error| format!("building the request: {error}"))?;
        let response = tokio::time::timeout(HEAD_TIMEOUT, self.client.request(http))
            .await
            .map_err(|elapsed| format!("no response head within {HEAD_TIMEOUT:?} ({elapsed})"))?
            .map_err(|error| format!("sending: {error}"))?;
        let status = response.status().as_u16();
        if request.kind == Kind::Stream || status < 400 {
            return Ok(Answer::Status {
                status,
                body: AnswerBody::Generic,
            });
        }
        let body = tokio::time::timeout(
            BODY_TIMEOUT,
            Limited::new(response.into_body(), BODY_LIMIT).collect(),
        )
        .await
        .map_err(|elapsed| format!("{status}: no error body within {BODY_TIMEOUT:?} ({elapsed})"))?
        .map_err(|error| format!("{status}: reading the error body: {error}"))?
        .to_bytes();
        Ok(Answer::Status {
            status,
            body: answer_body(status, &body),
        })
    }
}

/// What an error body of a `status` answer says ([`AnswerBody`]).
fn answer_body(status: u16, body: &[u8]) -> AnswerBody {
    let text = String::from_utf8_lossy(body);
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
        return AnswerBody::Generic;
    };
    if let Some(typed) = typed_error(&value) {
        return AnswerBody::Typed(typed);
    }
    let reason = hyper::StatusCode::from_u16(status)
        .ok()
        .and_then(|code| code.canonical_reason());
    let message = value.get("message").and_then(serde_json::Value::as_str);
    let names_something = value.get("errorCode").is_some()
        || message.is_some_and(|message| Some(message) != reason && !message.is_empty());
    if names_something {
        AnswerBody::Named
    } else {
        AnswerBody::Generic
    }
}

#[cfg(test)]
mod tests {
    use super::{AnswerBody, answer_body};
    use crate::suites::client_unit::record::canned::TypedError;

    #[test]
    fn an_error_body_is_typed_named_or_generic() {
        let lake = br#"{"error":{"type":"queryParseError","description":"x"}}"#;
        assert_eq!(
            answer_body(400, lake),
            AnswerBody::Typed(TypedError {
                kind: "queryParseError".into(),
                items: Vec::new(),
            })
        );
        let wrapped = br#"{"error":{"type":"mutationError","description":"Mutation failed: x","items":[{"error":{"type":"documentAlreadyExistsError"},"index":0},{"index":1}]}}"#;
        assert_eq!(
            answer_body(409, wrapped),
            AnswerBody::Typed(TypedError {
                kind: "mutationError".into(),
                items: vec![Some("documentAlreadyExistsError".into()), None],
            })
        );
        let dataset =
            br#"{"statusCode":404,"error":"Not Found","message":"Dataset \"x\" not found"}"#;
        assert_eq!(answer_body(404, dataset), AnswerBody::Named);
        let project = br#"{"statusCode":404,"error":"Not Found","message":"Project not found","errorCode":"SIO-404-PNF"}"#;
        assert_eq!(answer_body(404, project), AnswerBody::Named);
        let bare = br#"{"statusCode":404,"error":"Not Found","message":"Not Found"}"#;
        assert_eq!(answer_body(404, bare), AnswerBody::Generic);
        assert_eq!(answer_body(404, b"not json"), AnswerBody::Generic);
        assert_eq!(answer_body(404, b""), AnswerBody::Generic);
    }
}
