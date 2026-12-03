//! A hook's delivery log as `sanity hooks logs` and `hooks attempt` read
//! it (`HookMessage` and `DeliveryAttempt` in `CLI/actions/hook/types.ts`,
//! `D:hooks-api`): [`HookMessage`], [`DeliveryAttempt`], and the
//! [`LogQuery`] of `GET …/<hook>/messages|attempts` (`offset`, `limit`,
//! `state`; the CLI sends none).

use serde::{Deserialize, Serialize};

use crate::ParamError;
use crate::data::param::scalar::UnknownNames;

/// One message of `GET /hooks/projects/<p>/<hook>/messages`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookMessage {
    /// Its id (the `idempotency-key` of its attempts).
    pub id: String,
    /// Its project.
    pub project_id: String,
    /// The dataset of its change.
    pub dataset: String,
    /// When it was enqueued (RFC 3339).
    pub created_at: String,
    /// Its failed attempts.
    pub failure_count: u32,
    /// The body it sends, as JSON text.
    pub payload: String,
    /// The last response status, or `null`.
    pub result_code: Option<i32>,
    /// `queued`, `sending`, `transientFailure`, `success`, `failure` or
    /// `canceled`.
    pub status: String,
}

/// One attempt of `GET /hooks/projects/<p>/<hook>/attempts` and the answer
/// of `GET /hooks/projects/<p>/attempts/<id>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeliveryAttempt {
    /// Its id.
    pub id: String,
    /// Its project.
    pub project_id: String,
    /// Its hook.
    pub hook_id: String,
    /// Its message.
    pub message_id: String,
    /// When it started (RFC 3339).
    pub created_at: String,
    /// When it ended (RFC 3339), or `null` while in progress.
    pub updated_at: Option<String>,
    /// Whether it is still running (never: attempts are recorded when
    /// they end).
    pub in_progress: bool,
    /// Whether it failed.
    pub is_failure: bool,
    /// `http`, `network`, `timeout`, `other`, or `null` when it delivered.
    pub failure_reason: Option<String>,
    /// The response status, or `null`.
    pub result_code: Option<i32>,
    /// The start of the response body, or `null`.
    pub result_body: Option<String>,
    /// How long it took, in milliseconds.
    pub duration: Option<u32>,
}

/// Which attempts a log query asks for (`state`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttemptStateQuery {
    /// `success`.
    Success,
    /// `failure`.
    Failure,
}

/// The query of a log read: a page and, for attempts, a state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LogQuery {
    /// `offset`: entries to skip.
    pub offset: Option<u32>,
    /// `limit`: entries at most.
    pub limit: Option<u32>,
    /// `state`: only successes or only failures.
    pub state: Option<AttemptStateQuery>,
}

impl LogQuery {
    /// The accepted `state` values.
    const STATES: &'static [&'static str] = &["success", "failure"];

    /// Reads the decoded query pairs; an unknown name is refused.
    pub fn parse(pairs: Vec<(String, String)>) -> Result<Self, ParamError> {
        let mut query = Self::default();
        let mut unknown = UnknownNames::default();
        for (name, value) in pairs {
            match name.as_str() {
                "offset" => query.offset = Some(number("offset", &value)?),
                "limit" => query.limit = Some(number("limit", &value)?),
                "state" => query.state = Some(state(value)?),
                // @sanity/client's request tag (`sanity.cli.…`): names the
                // caller for request logs, never changes the answer.
                "tag" => {}
                _ => unknown.push(name),
            }
        }
        unknown.refuse()?;
        Ok(query)
    }
}

/// A count: a non-negative integer.
fn number(name: &'static str, value: &str) -> Result<u32, ParamError> {
    value
        .parse()
        .map_err(|error: std::num::ParseIntError| ParamError::Invalid {
            name,
            value: value.to_owned(),
            reason: error.to_string(),
        })
}

fn state(value: String) -> Result<AttemptStateQuery, ParamError> {
    match value.as_str() {
        "success" => Ok(AttemptStateQuery::Success),
        "failure" => Ok(AttemptStateQuery::Failure),
        _ => Err(ParamError::InvalidChoice {
            name: "state",
            value,
            expected: LogQuery::STATES,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(query: &[(&str, &str)]) -> Vec<(String, String)> {
        query
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect()
    }

    #[test]
    fn reads_the_page_and_state() {
        let query = LogQuery::parse(pairs(&[
            ("tag", "sanity.cli.hook.logs"),
            ("offset", "5"),
            ("limit", "10"),
            ("state", "failure"),
        ]));
        assert_eq!(
            query,
            Ok(LogQuery {
                offset: Some(5),
                limit: Some(10),
                state: Some(AttemptStateQuery::Failure),
            })
        );
        assert_eq!(LogQuery::parse(Vec::new()), Ok(LogQuery::default()));
    }

    #[test]
    fn refuses_unknown_names_bad_numbers_and_states() {
        assert!(matches!(
            LogQuery::parse(pairs(&[("cursor", "x")])),
            Err(ParamError::Unknown(_))
        ));
        assert!(matches!(
            LogQuery::parse(pairs(&[("limit", "-1")])),
            Err(ParamError::Invalid { name: "limit", .. })
        ));
        assert!(matches!(
            LogQuery::parse(pairs(&[("state", "queued")])),
            Err(ParamError::InvalidChoice { name: "state", .. })
        ));
    }

    #[test]
    fn an_attempt_has_the_clis_field_names() {
        let attempt = DeliveryAttempt {
            id: "a".into(),
            project_id: "p".into(),
            hook_id: "h".into(),
            message_id: "m".into(),
            created_at: "t".into(),
            updated_at: None,
            in_progress: false,
            is_failure: true,
            failure_reason: Some("http".into()),
            result_code: Some(500),
            result_body: None,
            duration: Some(3),
        };
        let json = serde_json::to_value(attempt).expect("an attempt serializes");
        for key in [
            "projectId",
            "hookId",
            "messageId",
            "inProgress",
            "isFailure",
            "failureReason",
            "resultCode",
            "resultBody",
            "updatedAt",
        ] {
            assert!(json.get(key).is_some(), "{key}");
        }
    }
}
