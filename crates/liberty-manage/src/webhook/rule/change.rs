//! What a rule is made of and what it decides, with no GROQ compiled:
//! the [`Operation`]s it fires on, its [`RuleSpec`] as sent, one
//! document's [`Change`], and the [`Verdict`] (or [`Skip`]) on
//! it.

use liberty_groq::Value;

/// A change a webhook may fire on.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Hash,
    schemars::JsonSchema,
    strum::EnumString,
    strum::IntoStaticStr,
)]
#[schemars(rename_all = "lowercase")]
#[strum(serialize_all = "lowercase")]
pub enum Operation {
    /// A document was created.
    Create,
    /// A document was changed.
    Update,
    /// A document was deleted (a published document unpublished included).
    Delete,
}

impl Operation {
    /// The name in `rule.on` and the `sanity-operation` header.
    pub fn as_str(self) -> &'static str {
        self.into()
    }

    /// The operation spelled `name`, if any.
    pub fn from_name(name: &str) -> Option<Self> {
        name.parse().ok()
    }

    pub(super) const fn bit(self) -> u8 {
        match self {
            Self::Create => 1,
            Self::Update => 2,
            Self::Delete => 4,
        }
    }
}

/// A rule: `{on, filter?, projection?}` with its operations parsed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleSpec {
    /// The operations it fires on.
    pub on: Vec<Operation>,
    /// A GROQ filter; blank or absent fires on every document.
    pub filter: Option<String>,
    /// A GROQ projection; blank or absent sends the document.
    pub projection: Option<String>,
}

/// One document's change, by the states it has on either side.
#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    /// It did not exist before.
    Created {
        /// The document after the change.
        after: Value,
    },
    /// It existed on both sides.
    Updated {
        /// The document before the change.
        before: Value,
        /// The document after the change.
        after: Value,
    },
    /// It does not exist after.
    Deleted {
        /// The document before the change.
        before: Value,
    },
}

impl Change {
    /// The operation this change is.
    pub const fn operation(&self) -> Operation {
        match self {
            Self::Created { .. } => Operation::Create,
            Self::Updated { .. } => Operation::Update,
            Self::Deleted { .. } => Operation::Delete,
        }
    }

    /// `@`, the before state and the after state.
    pub(super) fn scope(&self) -> (&Value, Option<&Value>, Option<&Value>) {
        match self {
            Self::Created { after } => (after, None, Some(after)),
            Self::Updated { before, after } => (after, Some(before), Some(after)),
            Self::Deleted { before } => (before, Some(before), None),
        }
    }
}

/// Why a rule did not fire.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Skip {
    /// The change's operation is not in `rule.on`.
    Operation,
    /// A draft, and the hook does not include drafts.
    Draft,
    /// A release version, and the hook does not include versions.
    Version,
    /// The filter is not `true` for the document.
    Filter,
}

/// A rule's decision on one change.
#[derive(Debug, Clone, PartialEq)]
pub enum Verdict {
    /// Not delivered.
    Skip(Skip),
    /// Delivered with this body.
    Deliver {
        /// The change's operation (`sanity-operation`).
        operation: Operation,
        /// The projection's result, or the document.
        body: Value,
    },
}
