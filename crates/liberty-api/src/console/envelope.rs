//! The console's JSON envelopes, one home for their serde form and their
//! JSON Schema: the routes (`commands`, `write`) encode and decode these
//! types, and the contract generator (`cargo xtask console-schema`) reads
//! their schemas through [`console_write_subschemas`].
//!
//! A read posts its command input and answers `{result}`. A write posts
//! [`WriteRequest`] and answers `{result}` or `{plan}`; a refusal the
//! person can act on answers 409 with [`ConfirmationNeeded`] or [`Refusal`].

use liberty_manage::{AuditEvent, ConfirmAnswer, ConfirmQuestion};
use schemars::{JsonSchema, Schema, SchemaGenerator};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The body of a console write.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct WriteRequest {
    /// The command's input (the generator substitutes its schema).
    pub(super) input: Value,
    /// Plan only: answer the audit row the change would write.
    #[serde(default)]
    pub(super) dry_run: bool,
    /// A person's answer to an earlier confirmation question; destructive
    /// commands only.
    #[serde(default)]
    pub(super) confirm: Option<ConfirmAnswer>,
}

/// A command that ran: its output.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Applied {
    /// The command's output (the generator substitutes its schema).
    pub(super) result: Value,
}

/// A dry run: the audit row the change would write. Nothing changed.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Planned {
    pub(super) plan: Box<AuditEvent>,
}

/// A destructive apply waits for a person: ask them this question and
/// post again with its answer in `confirm`.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct ConfirmationNeeded {
    pub(super) confirmation: Box<ConfirmQuestion>,
}

/// Why a write did not run, when the person can act on it.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Refusal {
    pub(super) code: RefusalCode,
    /// What happened and what to do next; ids only, never a value. For a
    /// refused `field`, the rule it breaks.
    pub(super) message: String,
    /// The input field an `invalid` refusal is about.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) field: Option<&'static str>,
}

impl Refusal {
    /// A refusal of kind `code` with `error`'s own message.
    pub(super) fn of(code: RefusalCode, error: &liberty_manage::Error) -> Self {
        Self {
            code,
            message: error.to_string(),
            field: None,
        }
    }
}

/// The kind of a refusal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(super) enum RefusalCode {
    /// The change collides with what the project holds now.
    Conflict,
    /// The confirmed id names another row now: ask again.
    ConfirmationStale,
    /// A value the command refuses (400), such as a webhook URL whose host
    /// is not public; the message names the rule and the field, never
    /// stored data.
    Invalid,
}

/// The JSON Schemas of the console's write envelopes, for the contract
/// generator.
#[derive(Debug)]
pub struct ConsoleWriteSchemas {
    /// [`WriteRequest`]: `{input, dryRun?, confirm?}`; `input` accepts any value.
    pub request: Schema,
    /// `{result}`; `result` accepts any value.
    pub applied: Schema,
    /// `{plan}`: the audit row a dry run would write.
    pub planned: Schema,
    /// 409 `{confirmation: {command, subject, place, identity}}`.
    pub confirmation: Schema,
    /// 409 or 400 `{code, message, field?}`.
    pub refusal: Schema,
}

/// Register the write envelopes with the caller's deserialization
/// (`inputs`) and serialization (`outputs`) generators, as
/// `CatalogEntry::subschemas` does for a command's types.
pub fn console_write_subschemas(
    inputs: &mut SchemaGenerator,
    outputs: &mut SchemaGenerator,
) -> ConsoleWriteSchemas {
    ConsoleWriteSchemas {
        request: inputs.subschema_for::<WriteRequest>(),
        applied: outputs.subschema_for::<Applied>(),
        planned: outputs.subschema_for::<Planned>(),
        confirmation: outputs.subschema_for::<ConfirmationNeeded>(),
        refusal: outputs.subschema_for::<Refusal>(),
    }
}

#[cfg(test)]
mod tests {
    use liberty_manage::RowIdentity;
    use serde_json::json;

    use super::*;

    #[test]
    fn a_write_request_defaults_to_an_unconfirmed_apply_and_refuses_unknown_fields() {
        let plain: WriteRequest = serde_json::from_value(json!({"input": {"a": 1}})).unwrap();
        assert!(!plain.dry_run && plain.confirm.is_none());
        let answer = ConfirmAnswer {
            subject: "i1".to_owned(),
            identity: RowIdentity::created_at(7),
        };
        let body = json!({"input": {}, "dryRun": true, "confirm": answer});
        let full: WriteRequest = serde_json::from_value(body).unwrap();
        assert!(full.dry_run);
        assert_eq!(full.confirm, Some(answer));
        for unknown in [
            json!({"input": {}, "dry_run": true}),
            json!({"dryRun": true}),
        ] {
            assert!(serde_json::from_value::<WriteRequest>(unknown).is_err());
        }
    }

    #[test]
    fn refusal_codes_are_camel_case() {
        let refusal = Refusal {
            code: RefusalCode::ConfirmationStale,
            message: "m".to_owned(),
            field: None,
        };
        assert_eq!(
            serde_json::to_value(refusal).unwrap(),
            json!({"code": "confirmationStale", "message": "m"})
        );
    }
}
