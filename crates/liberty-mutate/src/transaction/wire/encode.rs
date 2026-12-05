//! Typed mutations written back as `/data/mutate` mutation objects: the
//! inverse of `decode`, so what a transaction executed can be logged
//! (`txn_log.mutations`) when no request sent it as JSON, as for the
//! mutations document actions expand to. One writer per kind; a patch is
//! written by the patch's own serializer. O(size of the mutations).

use serde::ser::SerializeMap;
use serde::{Serialize, Serializer};

use crate::patch::write_target;
use crate::transaction::mutation::{Delete, DeleteHistory, Mutation};

/// `{"<kind>": <body>}`, as `decode` reads it.
impl Serialize for Mutation {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(1))?;
        match self {
            Self::Create(document) => map.serialize_entry("create", document.body())?,
            Self::CreateOrReplace(document) => {
                map.serialize_entry("createOrReplace", document.body())?;
            }
            Self::CreateIfNotExists(document) => {
                map.serialize_entry("createIfNotExists", document.body())?;
            }
            Self::Delete(delete) => map.serialize_entry("delete", delete)?,
            Self::Patch(patch) => map.serialize_entry("patch", patch)?,
        }
        map.end()
    }
}

/// `{id}` or `{query, params?}`, then `ifRevisionID?` and `purge` when set.
impl Serialize for Delete {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        write_target(&mut map, &self.target)?;
        if let Some(revision) = &self.if_revision_id {
            map.serialize_entry("ifRevisionID", revision)?;
        }
        if self.history == DeleteHistory::Purge {
            map.serialize_entry("purge", &true)?;
        }
        map.end()
    }
}

#[cfg(test)]
mod tests {
    use liberty_value::{Array, Value};

    use crate::decode_mutations;

    /// Every kind written back is what was read, byte for byte (key order
    /// as sent).
    #[test]
    fn decoded_mutations_write_back_as_sent() {
        let sent = r#"[{"create":{"_id":"drafts.a","_type":"t","n":1}},{"createOrReplace":{"_id":"a","_type":"t"}},{"createIfNotExists":{"_id":"b","_type":"t"}},{"delete":{"id":"c","ifRevisionID":"r1","purge":true}},{"delete":{"query":"*[_type == $t]","params":{"t":"x"}}},{"patch":{"id":"a","ifRevisionID":"r2","set":{"x":1},"unset":["y"],"insert":{"after":"z[-1]","items":[1]},"dec":{"n":2},"diffMatchPatch":{"s":"@@ -1 +1 @@\n-a\n+b\n"}}}]"#;
        let items: Value = sent.parse().unwrap();
        let Value::Array(items) = items else {
            panic!("an array")
        };
        let decoded = decode_mutations(&items).unwrap();
        let written = serde_json::to_string(&decoded).unwrap();
        let reread: Value = written.parse().unwrap();
        assert_eq!(
            reread.to_json_string(),
            Value::Array(items).to_json_string()
        );
        assert!(matches!(reread, Value::Array(ref a) if Array::len(a) == 6));
    }
}
