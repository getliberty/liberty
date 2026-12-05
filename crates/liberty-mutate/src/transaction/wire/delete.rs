//! The `delete` mutation's wire object: `{id}` or `{query, params?}`, with
//! `ifRevisionID?` and `purge?`. The selection keys and `ifRevisionID` are
//! read by the patch reader's [`read_selecting`], so a delete and a patch
//! select alike.

use std::fmt;

use serde::de::{self, Deserializer, MapAccess, Visitor};

use crate::patch::{Selected, read_selecting};
use crate::transaction::mutation::{Delete, DeleteHistory};

/// Reads a `delete` object from `deserializer`. O(its size).
pub(crate) fn read<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Delete, D::Error> {
    deserializer.deserialize_map(DeleteVisitor)
}

struct DeleteVisitor;

impl<'de> Visitor<'de> for DeleteVisitor {
    type Value = Delete;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a delete object")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut access: A) -> Result<Delete, A::Error> {
        let mut history = DeleteHistory::Keep;
        let Selected {
            target,
            if_revision_id,
        } = read_selecting(&mut access, |key, access| match key {
            "purge" => {
                history = if access.next_value::<bool>()? {
                    DeleteHistory::Purge
                } else {
                    DeleteHistory::Keep
                };
                Ok(())
            }
            other => Err(de::Error::custom(format!(
                "unknown delete key `{other}`, expected `id`, `query`, `params`, \
                 `ifRevisionID` or `purge`"
            ))),
        })?;
        Ok(Delete {
            target,
            if_revision_id,
            history,
        })
    }
}
