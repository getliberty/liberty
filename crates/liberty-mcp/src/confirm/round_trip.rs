//! The stateless confirmation of a 2026-07-28 client (SEP-2322 multi round
//! trip): the first call answers `InputRequiredResult` with the form and a
//! request state sealed by rmcp's `RequestStateCodec` (HMAC-SHA256, TTL
//! `McpLimits::confirm_ttl`); the client calls again with the state and the
//! person's answer.
//!
//! The state holds only the id to delete and the identity of the row it
//! names ([`ConfirmAnswer`]), signed, not encrypted. It is bound ([`Binding`]) to
//! the presented token, the tool and the canonical arguments, so it opens
//! for no other caller, tool or arguments. It authorises nothing: the
//! pipeline re-checks scope, grants, the id and the row. A replay within
//! the TTL is harmless: after the delete the row is not found, and after a
//! re-create under the same id it is another row (`confirmation_stale`).

use std::fmt;
use std::time::Duration;

use liberty_manage::{ConfirmAnswer, ConfirmQuestion, RequestId};
use rmcp::ErrorData;
use rmcp::model::{
    ElicitRequest, ElicitRequestParams, ElicitResult, ElicitationSchema, InputRequest,
    InputRequiredResult, InputResponses, RequestStateCodec, SealOptions,
};
use serde_json::Value;
use zeroize::Zeroizing;

use super::question::{Confirmation, FIELD, judge, message};
use crate::auth::BearerToken;
use crate::reply::{self, ToolErrorCode, tool_error};

/// Bytes of a [`RequestStateKey`].
const KEY_BYTES: usize = 32;
const _: () = assert!(KEY_BYTES >= RequestStateCodec::MIN_KEY_LENGTH);

/// Names the format of a binding, so a state sealed under another one
/// never opens.
const BINDING_VERSION: &[u8] = b"liberty-mcp-confirm-v1";

/// The key request states are signed with. Every node that may receive a
/// client's retry needs the same key. Wiped on drop; its `Debug` never
/// shows it.
#[derive(Clone)]
pub struct RequestStateKey(Zeroizing<[u8; KEY_BYTES]>);

impl RequestStateKey {
    /// A key of 32 bytes of high-entropy material (a derived key or random
    /// bytes, never a password).
    pub fn new(bytes: [u8; KEY_BYTES]) -> Self {
        Self(Zeroizing::new(bytes))
    }
}

impl fmt::Debug for RequestStateKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RequestStateKey([redacted])")
    }
}

/// What a sealed state is bound to: the presented token, the tool and the
/// canonical arguments (keys sorted), each length-prefixed.
pub(crate) struct Binding(Zeroizing<Vec<u8>>);

impl Binding {
    pub(crate) fn new(token: &BearerToken, tool: &str, input: &Value) -> Self {
        let mut canonical = input.clone();
        canonical.sort_all_objects();
        let arguments = canonical.to_string();
        let mut bytes = Vec::with_capacity(
            BINDING_VERSION.len() + 24 + token.expose().len() + tool.len() + arguments.len(),
        );
        bytes.extend_from_slice(BINDING_VERSION);
        for part in [token.expose(), tool, &arguments] {
            bytes.extend_from_slice(&(part.len() as u64).to_be_bytes());
            bytes.extend_from_slice(part.as_bytes());
        }
        Self(Zeroizing::new(bytes))
    }
}

/// Seals and opens confirmation states. Built once per server.
pub(crate) struct StateSeal {
    codec: RequestStateCodec,
    ttl: Duration,
}

impl fmt::Debug for StateSeal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StateSeal")
            .field("ttl", &self.ttl)
            .finish_non_exhaustive()
    }
}

impl StateSeal {
    pub(crate) fn new(key: &RequestStateKey, ttl: Duration) -> Self {
        Self {
            codec: RequestStateCodec::new_unchecked(key.0.to_vec()),
            ttl,
        }
    }

    /// The first answer: the question as a form, and the sealed id and row.
    pub(crate) fn ask(
        &self,
        question: &ConfirmQuestion,
        form: &ElicitationSchema,
        binding: &Binding,
    ) -> Result<InputRequiredResult, ErrorData> {
        let request = ElicitRequest::new(ElicitRequestParams::FormElicitationParams {
            meta: None,
            message: message(question),
            requested_schema: form.clone(),
        });
        let asked = serde_json::to_vec(&question.answered())
            .map_err(|unencodable| reply::internal(&RequestId::new(), &unencodable))?;
        let options = SealOptions::new().associated_data(&binding.0).ttl(self.ttl);
        let state = self.codec.seal_with(&asked, &options);
        Ok(InputRequiredResult::new(
            Some([(FIELD.to_owned(), InputRequest::Elicitation(request))].into()),
            Some(state),
        ))
    }

    /// The retry: the person's answer judged against the sealed id. A state
    /// that does not open for this call is a protocol error; nothing runs.
    pub(crate) fn answer(
        &self,
        state: &str,
        responses: Option<&InputResponses>,
        binding: &Binding,
    ) -> Result<Confirmation, ErrorData> {
        let stale = || {
            ErrorData::invalid_params(
                "confirmation expired or does not match this call; call the tool again",
                None,
            )
        };
        let sealed = self.codec.open_with(state, &binding.0).map_err(|refused| {
            tracing::info!(error = %refused, "a confirmation state did not open for this call");
            stale()
        })?;
        // Only this server seals states, and only a `ConfirmAnswer`.
        let asked: ConfirmAnswer = serde_json::from_slice(&sealed)
            .map_err(|unreadable| reply::internal(&RequestId::new(), &unreadable))?;
        let unreadable = || {
            Confirmation::Refused(tool_error(
                ToolErrorCode::ConfirmationFailed,
                "the call carried no readable confirmation answer; nothing was deleted",
            ))
        };
        let Some(answer) = responses.and_then(|responses| responses.get(FIELD)) else {
            return Ok(unreadable());
        };
        Ok(
            match serde_json::from_value::<ElicitResult>(answer.clone()) {
                Ok(answer) => judge(&answer, asked),
                Err(malformed) => {
                    // The parser's message may quote the answer, which is
                    // the person's text: only where and what kind.
                    tracing::info!(
                        category = ?malformed.classify(),
                        line = malformed.line(),
                        column = malformed.column(),
                        "a confirmation answer is not an elicitation result"
                    );
                    unreadable()
                }
            },
        )
    }
}
