//! Reading patch objects from the wire: a whole patch (target,
//! `ifRevisionID`, operations), or only the operations of an action's
//! patch. The selection reader is shared with `delete`.

use std::fmt;

use liberty_core::{DocumentId, Rev};
use liberty_value::{Object, Value};
use serde::de::{self, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};

use crate::patch::kind::{PatchOp, PatchOpKind};
use crate::patch::model::{Patch, Target};

impl<'de> Deserialize<'de> for Patch {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(PatchVisitor)
    }
}

struct PatchVisitor;

/// What a mutation object that selects documents (`patch`, `delete`) has
/// besides its own keys.
pub(crate) struct Selected {
    /// The documents the selection keys name.
    pub(crate) target: Target,
    /// `ifRevisionID`.
    pub(crate) if_revision_id: Option<Rev>,
}

/// Reads a mutation object that selects documents (`patch`, `delete`): the
/// selection keys and `ifRevisionID` here, every other key with `own`. The
/// one reader of a mutation's [`Target`], so a patch and a delete select
/// alike. O(its size).
pub(crate) fn read_selecting<'de, A: MapAccess<'de>>(
    access: &mut A,
    mut own: impl FnMut(&str, &mut A) -> Result<(), A::Error>,
) -> Result<Selected, A::Error> {
    let mut selection = Selection::default();
    let mut if_revision_id = None;
    while let Some(key) = access.next_key::<String>()? {
        if selection.read(&key, access)? {
            continue;
        }
        match key.as_str() {
            "ifRevisionID" => if_revision_id = Some(access.next_value::<Rev>()?),
            other => own(other, access)?,
        }
    }
    Ok(Selected {
        target: selection.into_target()?,
        if_revision_id,
    })
}

/// The selection keys of a patch or a delete (`id`, or `query` with
/// `params`), as read.
#[derive(Default)]
struct Selection {
    id: Option<DocumentId>,
    query: Option<String>,
    params: Option<Object>,
}

impl Selection {
    /// Reads the value of `key` if it is a selection key; whether it was.
    fn read<'de, A: MapAccess<'de>>(
        &mut self,
        key: &str,
        access: &mut A,
    ) -> Result<bool, A::Error> {
        match key {
            "id" => self.id = Some(access.next_value::<DocumentId>()?),
            "query" => self.query = Some(access.next_value::<String>()?),
            "params" => match access.next_value::<Value>()? {
                Value::Object(params) => self.params = Some(params),
                _ => return Err(de::Error::custom("`params` must be an object")),
            },
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// The target the keys name.
    fn into_target<E: de::Error>(self) -> Result<Target, E> {
        match (self.id, self.query, self.params) {
            (Some(id), None, None) => Ok(Target::Id(id)),
            (None, Some(query), params) => Ok(Target::Query {
                query,
                params: params.unwrap_or_default(),
            }),
            (None, None, _) => Err(E::custom("a mutation needs `id` or `query`")),
            (Some(_), _, _) => Err(E::custom(
                "a mutation has either `id` or `query` (with `params`), not both",
            )),
        }
    }
}

/// The keys a patch object has besides its operations.
const PATCH_KEYS: &str = "`id`, `query`, `params`, `ifRevisionID`";
/// The keys an action's targetless patch object has besides its operations.
const ACTION_PATCH_KEYS: &str = "`ifRevisionID`";

/// Reads operation `key` into `ops`. An unknown or repeated key is an
/// error that names `other_keys`, the keys allowed besides operations.
fn read_op<'de, A: MapAccess<'de>>(
    ops: &mut Vec<PatchOp>,
    key: &str,
    access: &mut A,
    other_keys: &str,
) -> Result<(), A::Error> {
    let Some(kind) = PatchOpKind::from_key(key) else {
        let keys: Vec<&str> = PatchOpKind::ALL.iter().map(|k| k.key()).collect();
        return Err(de::Error::custom(format!(
            "unknown patch key `{key}`, expected {other_keys} or one of {}",
            keys.join(", ")
        )));
    };
    if ops.iter().any(|existing| existing.kind() == kind) {
        return Err(de::Error::custom(format!("duplicate patch key `{key}`")));
    }
    ops.push(PatchOp::read(kind, access)?);
    Ok(())
}

/// The operations of a patch without a target: an action's `patch`, whose document the action names.
pub(crate) struct PatchOps(pub(crate) Vec<PatchOp>);

impl<'de> Deserialize<'de> for PatchOps {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(PatchOpsVisitor)
    }
}

struct PatchOpsVisitor;

impl<'de> Visitor<'de> for PatchOpsVisitor {
    type Value = PatchOps;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an object of patch operations")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut access: A) -> Result<PatchOps, A::Error> {
        let mut ops = Vec::new();
        while let Some(key) = access.next_key::<String>()? {
            read_op(&mut ops, &key, &mut access, "no target keys")?;
        }
        Ok(PatchOps(ops))
    }
}

/// A targetless action patch: optional `ifRevisionID` plus operations
/// (`@sanity/client` `PatchOperations`: `document.edit`, `document.variant.edit`,
/// `variant.definition.edit`, `release.edit`), rejecting target keys.
#[derive(Debug, Clone)]
pub struct ActionPatch {
    /// Revision required on the document selected by the action.
    pub if_revision_id: Option<Rev>,
    /// Operations in wire order.
    pub ops: Vec<PatchOp>,
}

impl<'de> Deserialize<'de> for ActionPatch {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(ActionPatchVisitor)
    }
}

struct ActionPatchVisitor;

impl<'de> Visitor<'de> for ActionPatchVisitor {
    type Value = ActionPatch;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an object of patch operations")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut access: A) -> Result<ActionPatch, A::Error> {
        let mut if_revision_id = None;
        let mut ops = Vec::new();
        while let Some(key) = access.next_key::<String>()? {
            match key.as_str() {
                "ifRevisionID" => {
                    if if_revision_id.is_some() {
                        return Err(de::Error::custom("duplicate patch key `ifRevisionID`"));
                    }
                    if_revision_id = Some(access.next_value::<Rev>()?);
                }
                other => read_op(&mut ops, other, &mut access, ACTION_PATCH_KEYS)?,
            }
        }
        Ok(ActionPatch {
            if_revision_id,
            ops,
        })
    }
}

impl<'de> Visitor<'de> for PatchVisitor {
    type Value = Patch;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a patch object")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut access: A) -> Result<Patch, A::Error> {
        let mut ops: Vec<PatchOp> = Vec::new();
        let Selected {
            target,
            if_revision_id,
        } = read_selecting(&mut access, |key, access| {
            read_op(&mut ops, key, access, PATCH_KEYS)
        })?;
        Ok(Patch {
            target,
            if_revision_id,
            ops,
        })
    }
}
