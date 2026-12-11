//! The confirmation of a destructive command on the `liberty` CLI, MCP
//! and the console: how a person confirmed ([`Confirm`]), what they are
//! asked ([`ConfirmQuestion`]) and answer ([`ConfirmAnswer`]), the identity
//! of the row a confirmation is bound to ([`RowIdentity`]), and the
//! pipeline's check.
//!
//! A question names an id, and an id can be reused: a dataset deleted and
//! created again has the same name. So the question carries the identity
//! of the row it was about (`Error::ConfirmationRequired`), the answer
//! carries it back ([`Confirm::Answered`]), and the pipeline compares it
//! with the row as it is now, read in the transaction that deletes it
//! (`Handler::identity`). Replaying an answer is harmless: after the delete
//! the row is not found, and after a re-create it is another row
//! (`Error::ConfirmationStale`).

use std::borrow::Cow;
use std::fmt;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::audit::Subject;
use crate::catalog::{CatalogEntry, CommandName, Effect};
use crate::error::{Error, Result};
use crate::service::context::{CallContext, Channel, Mode};
use crate::service::handler::{Call, Handler};
use crate::service::port::ManageTx;
use crate::tenancy::Target;

/// The immutable identity of the row a destructive command deletes: its
/// never-reused key, or the instant it was created. Opaque: a front end
/// carries it from the question to the answer and the pipeline compares
/// it. Its JSON form is a string (`key:<n>`, `created:<n>`), so a browser
/// carries the full 64 bits without reading them as a number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RowIdentity(Identity);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Identity {
    Key(i64),
    CreatedAt(i64),
}

const KEY: &str = "key:";
const CREATED_AT: &str = "created:";

impl RowIdentity {
    /// A row with a key its table never reuses (an identity column).
    pub const fn key(key: i64) -> Self {
        Self(Identity::Key(key))
    }

    /// A row whose id can be reused, by when it was created: Unix time in
    /// microseconds, the store's precision (a re-create is a later
    /// transaction, so a later instant).
    pub const fn created_at(unix_micros: i64) -> Self {
        Self(Identity::CreatedAt(unix_micros))
    }
}

impl fmt::Display for RowIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Identity::Key(key) => write!(f, "{KEY}{key}"),
            Identity::CreatedAt(micros) => write!(f, "{CREATED_AT}{micros}"),
        }
    }
}

impl Serialize for RowIdentity {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for RowIdentity {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        let parsed = if let Some(key) = text.strip_prefix(KEY) {
            key.parse().map(Self::key)
        } else if let Some(micros) = text.strip_prefix(CREATED_AT) {
            micros.parse().map(Self::created_at)
        } else {
            return Err(D::Error::custom(format_args!(
                "a row identity starts with `{KEY}` or `{CREATED_AT}`; copy it from the confirmation question"
            )));
        };
        parsed.map_err(|error| D::Error::custom(format_args!("row identity: {error}")))
    }
}

impl JsonSchema for RowIdentity {
    fn schema_name() -> Cow<'static, str> {
        "RowIdentity".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "string",
            "pattern": "^(key|created):-?[0-9]{1,19}$",
            "description": "Opaque: copy it from the confirmation question into the answer."
        })
    }
}

/// What a person is asked before a destructive apply runs: the command,
/// the id it deletes, where that id lives (a bare id such as a dataset name
/// is the same in every project) and the row it names. Ids only, by type.
/// `Error::ConfirmationRequired` carries it; MCP asks it as a form and the
/// console answers it as JSON, both from this one type.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
pub struct ConfirmQuestion {
    /// The command (`invite.revoke`).
    #[schemars(with = "String")]
    pub command: CommandName,
    /// The id to confirm with.
    #[schemars(with = "String")]
    pub subject: Subject,
    /// Where the subject lives (`<project>`, `<project>/<dataset>`).
    #[schemars(with = "String")]
    pub place: Target,
    /// The row the question is about; an answer carries it back.
    pub identity: RowIdentity,
}

impl ConfirmQuestion {
    /// The answer a person gives by typing the subject's id.
    pub fn answered(&self) -> ConfirmAnswer {
        ConfirmAnswer {
            subject: self.subject.to_string(),
            identity: self.identity,
        }
    }
}

/// A person's answer to a confirmation question: the id they typed and the
/// question's `identity`. Not a capability: the pipeline compares both with
/// the row as it is when the call runs, after scope and grants.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ConfirmAnswer {
    /// The id the person typed.
    pub subject: String,
    /// The question's `identity`.
    pub identity: RowIdentity,
}

/// How a person confirmed a destructive call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Confirm {
    /// The id, typed with the call itself (`liberty … --confirm <id>`):
    /// it confirms the row that has the id when the call runs.
    Typed(String),
    /// The answer to an earlier `Error::ConfirmationRequired` (MCP, the
    /// console). The call runs only while the id still names that row.
    Answered(ConfirmAnswer),
}

/// The confirmation stage: a destructive apply on the `liberty` CLI or
/// MCP (Sanity's own CLI asks over HTTP itself) runs only when `confirm`
/// confirms the row `cmd` deletes, as `tx` reads it now.
pub(crate) async fn confirmation<C: Handler>(
    ctx: &CallContext,
    mode: Mode,
    (cmd, call): (&C, &Call<'_>),
    tx: &mut ManageTx,
    confirm: Option<&Confirm>,
) -> Result<()> {
    let entry = C::ENTRY;
    let needed = entry.effect() == Effect::Destructive
        && mode == Mode::Apply
        && matches!(ctx.channel(), Channel::Generated(_));
    if !needed {
        return Ok(());
    }
    let identity = cmd.identity(call, tx).await?;
    confirmed(&entry, (&cmd.subject(), &cmd.target()), identity, confirm)
}

/// Refuses the call unless `confirm` confirms `subject` in `place` as the
/// row is now (`identity`); a refusal names the id, where it lives and the
/// row, so a front end can ask.
pub(crate) fn confirmed(
    entry: &CatalogEntry,
    (subject, place): (&Subject, &Target),
    identity: RowIdentity,
    confirm: Option<&Confirm>,
) -> Result<()> {
    let id = subject.to_string();
    match confirm {
        Some(Confirm::Typed(typed)) if *typed == id => Ok(()),
        Some(Confirm::Answered(answer)) if answer.subject == id => {
            if answer.identity == identity {
                Ok(())
            } else {
                Err(Error::ConfirmationStale {
                    command: entry.name(),
                    subject: subject.clone(),
                })
            }
        }
        _ => Err(Error::ConfirmationRequired(Box::new(ConfirmQuestion {
            command: entry.name(),
            subject: subject.clone(),
            place: place.clone(),
            identity,
        }))),
    }
}

#[cfg(test)]
mod tests {
    use super::RowIdentity;

    #[test]
    fn identity_survives_its_trip_through_json() {
        for identity in [
            RowIdentity::key(i64::MIN),
            RowIdentity::created_at(1_765_000_000_123_456),
            RowIdentity::created_at(i64::MAX),
        ] {
            let text = serde_json::to_string(&identity).expect("encode");
            let back: RowIdentity = serde_json::from_str(&text).expect("decode");
            assert_eq!(back, identity, "{text}");
        }
        assert_ne!(RowIdentity::key(1), RowIdentity::created_at(1));
        let text = serde_json::to_string(&RowIdentity::created_at(5)).expect("encode");
        assert_eq!(text, r#""created:5""#, "a string, never a JSON number");
        for refused in [
            r#""5""#,
            r#""key:""#,
            r#""key:x""#,
            "5",
            r#""created:99999999999999999999""#,
        ] {
            assert!(
                serde_json::from_str::<RowIdentity>(refused).is_err(),
                "{refused}"
            );
        }
    }
}
