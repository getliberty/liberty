//! A patch: an ordered list of operations.

use liberty_value::Value;

use crate::{Error, Op, wire};

/// A Mendoza patch. Its serde form is the flat JSON array wire format, e.g.
/// `[19, 0, 10, 0, 14, "name"]`. An empty patch leaves a document unchanged.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Patch(Vec<Op>);

impl Patch {
    /// A patch made of the given operations.
    pub fn new(ops: Vec<Op>) -> Self {
        Self(ops)
    }

    /// The operations, in execution order.
    pub fn ops(&self) -> &[Op] {
        &self.0
    }

    /// Consumes the patch, returning its operations.
    pub fn into_ops(self) -> Vec<Op> {
        self.0
    }

    /// Whether the patch has no operations.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Decodes a patch from its wire array. O(items): the values and
    /// strings it carries are shared with `wire`, not copied.
    pub fn from_value(wire: &Value) -> Result<Self, Error> {
        match wire {
            Value::Array(items) => wire::decode(items).map(Self),
            _ => Err(Error::NotAnArray),
        }
    }

    /// The patch as its wire array. O(ops): values are shared.
    pub fn to_value(&self) -> Value {
        Value::Array(wire::encode(&self.0))
    }

    /// Decodes a patch from a `serde_json` wire array (migration adapter:
    /// copies the array into a [`Value`] first). Fails like
    /// [`Patch::from_value`], or with [`Error::TooDeep`] if a value in it
    /// nests deeper than [`crate::MAX_DEPTH`].
    pub fn from_json(wire: &serde_json::Value) -> Result<Self, Error> {
        let wire = Value::try_from(wire).map_err(Error::from_value_error)?;
        Self::from_value(&wire)
    }

    /// The patch as a `serde_json` wire array (migration adapter: a copy).
    /// For tests and tools only: `serde_json`'s own writer prints numbers
    /// unlike `JSON.stringify` (`1e-6`), so client output writes
    /// [`Patch::to_value`] with `Value::write_json`.
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::Value::from(&self.to_value())
    }
}

/// Decodes a patch from a `serde_json` wire array (migration adapter; see
/// [`Patch::from_json`]).
impl TryFrom<serde_json::Value> for Patch {
    type Error = Error;

    fn try_from(wire: serde_json::Value) -> Result<Self, Error> {
        Self::from_json(&wire)
    }
}

impl From<Vec<Op>> for Patch {
    fn from(ops: Vec<Op>) -> Self {
        Self(ops)
    }
}
