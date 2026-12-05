//! Sanity's JSON wire format for patches: writing them, and reading their
//! parts (path maps, inserts); whole patch objects are read in `read`.

use std::fmt;
use std::marker::PhantomData;

use liberty_core::Rev;
use liberty_value::{Object, ObjectBuilder, Str, UniqueEntries, Value};
use serde::de::{self, MapAccess, Visitor};
use serde::ser::{self, SerializeMap};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::patch::compile::CompiledPatch;
use crate::patch::kind::{PatchOp, PatchOpKind};
use crate::patch::model::{InsertOp, InsertPosition, Patch, PathMap, Target};

impl<V: Serialize> Serialize for PathMap<V> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (path, value) in &self.0 {
            map.serialize_entry(path.as_str(), value)?;
        }
        map.end()
    }
}

impl<'de, V: Deserialize<'de>> Deserialize<'de> for PathMap<V> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct PathMapVisitor<V>(PhantomData<V>);

        impl<'de, V: Deserialize<'de>> Visitor<'de> for PathMapVisitor<V> {
            type Value = PathMap<V>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an object keyed by path")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut access: A) -> Result<Self::Value, A::Error> {
                let mut entries = UniqueEntries::default();
                while let Some((path, value)) = access.next_entry::<String, V>()? {
                    entries.insert(path, value);
                }
                Ok(PathMap(entries.into_vec()))
            }
        }

        deserializer.deserialize_map(PathMapVisitor(PhantomData))
    }
}

impl Serialize for InsertOp {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(2))?;
        map.serialize_entry(self.position.key(), &self.path)?;
        map.serialize_entry("items", &self.items)?;
        map.end()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InsertWire {
    before: Option<String>,
    after: Option<String>,
    replace: Option<String>,
    items: Vec<Value>,
}

impl<'de> Deserialize<'de> for InsertOp {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = InsertWire::deserialize(deserializer)?;
        // `before` wins over `after`, which wins over `replace`, as in the
        // original.
        let (position, path) = match (wire.before, wire.after, wire.replace) {
            (Some(path), _, _) => (InsertPosition::Before, path),
            (None, Some(path), _) => (InsertPosition::After, path),
            (None, None, Some(path)) => (InsertPosition::Replace, path),
            (None, None, None) => {
                return Err(de::Error::custom(
                    "insert needs one of `before`, `after` or `replace`",
                ));
            }
        };
        Ok(Self {
            position,
            path,
            items: wire.items,
        })
    }
}

impl Serialize for Patch {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        write_patch(
            serializer,
            &self.target,
            self.if_revision_id.as_ref(),
            &self.ops,
        )
    }
}

/// A compiled patch writes the operations it was compiled from: the same
/// object as its [`Patch`].
impl Serialize for CompiledPatch {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        write_patch(serializer, self.target(), self.if_revision_id(), self.ops())
    }
}

/// The selection keys of a patch or a delete: `id`, or `query` and
/// `params` (left out when empty).
pub(crate) fn write_target<M: SerializeMap>(map: &mut M, target: &Target) -> Result<(), M::Error> {
    match target {
        Target::Id(id) => map.serialize_entry("id", id),
        Target::Query { query, params } => {
            map.serialize_entry("query", query)?;
            if params.is_empty() {
                return Ok(());
            }
            map.serialize_entry("params", &Value::Object(params.clone()))
        }
    }
}

/// The one writer of a patch object: its selection, `ifRevisionID`, then
/// one key per operation kind, in wire order.
fn write_patch<S: Serializer>(
    serializer: S,
    target: &Target,
    if_revision_id: Option<&Rev>,
    ops: &[PatchOp],
) -> Result<S::Ok, S::Error> {
    let mut map = serializer.serialize_map(None)?;
    write_target(&mut map, target)?;
    if let Some(revision) = if_revision_id {
        map.serialize_entry("ifRevisionID", revision)?;
    }
    // One key per kind: operations of one kind are merged into it.
    for &kind in PatchOpKind::ALL {
        let mut kind_ops = ops.iter().filter(|op| op.kind() == kind);
        let Some(first) = kind_ops.next() else {
            continue;
        };
        match first {
            PatchOp::Insert(insert) => {
                if kind_ops.next().is_some() {
                    return Err(ser::Error::custom(format!(
                        "a patch holds at most one `{}` operation",
                        kind.key()
                    )));
                }
                map.serialize_entry(kind.key(), insert)?;
            }
            PatchOp::Unset(paths) => {
                let mut all: Vec<&str> = paths.iter().map(String::as_str).collect();
                for op in kind_ops {
                    if let PatchOp::Unset(more) = op {
                        all.extend(more.iter().map(String::as_str));
                    }
                }
                map.serialize_entry(kind.key(), &all)?;
            }
            PatchOp::Set(_)
            | PatchOp::SetIfMissing(_)
            | PatchOp::Inc(_)
            | PatchOp::Dec(_)
            | PatchOp::DiffMatchPatch(_) => {
                let mut merged = Object::builder();
                for op in std::iter::once(first).chain(kind_ops) {
                    merge_entries(op, &mut merged);
                }
                map.serialize_entry(kind.key(), &Value::Object(merged.build()))?;
            }
        }
    }
    map.end()
}

/// Adds the path-keyed entries of `op` to `merged`; a path written twice
/// keeps its first position and the last value. `unset` and `insert` have
/// no such entries (they are written above).
fn merge_entries(op: &PatchOp, merged: &mut ObjectBuilder) {
    match op {
        PatchOp::Set(map) | PatchOp::SetIfMissing(map) => {
            for (path, value) in &map.0 {
                merged.insert(path.clone(), value.clone());
            }
        }
        PatchOp::Inc(map) | PatchOp::Dec(map) => {
            for (path, delta) in &map.0 {
                merged.insert(path.clone(), Value::Number(*delta));
            }
        }
        PatchOp::DiffMatchPatch(map) => {
            for (path, text) in &map.0 {
                merged.insert(path.clone(), Value::String(Str::from(text.as_str())));
            }
        }
        PatchOp::Unset(_) | PatchOp::Insert(_) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(body: &str) -> Patch {
        serde_json::from_str(body).unwrap_or_else(|error| panic!("{error}: {body}"))
    }

    /// The paths of the patch's one `set`, with their numbers.
    fn set_entries(patch: &Patch) -> Vec<(String, f64)> {
        let [PatchOp::Set(paths)] = &patch.ops[..] else {
            panic!("expected one `set`: {patch:?}");
        };
        let number = |value: &Value| value.as_f64().unwrap_or(f64::NAN);
        paths
            .0
            .iter()
            .map(|(path, value)| (path.to_string(), number(value)))
            .collect()
    }

    /// `@sanity/mutator` gets the body from `JSON.parse`: a repeated path
    /// keeps its first position and takes the last value. The position is
    /// observable, because operations run in path order.
    #[test]
    fn a_repeated_path_keeps_its_first_position_and_the_last_value() {
        let patch = read(r#"{"id":"a","set":{"x":1,"y":2,"x":3}}"#);
        assert_eq!(
            set_entries(&patch),
            [("x".to_owned(), 3.0), ("y".to_owned(), 2.0)]
        );
    }

    /// Above 32 paths repeats are found through a hash index, by the same
    /// rule.
    #[test]
    fn a_large_path_map_keeps_the_rule() {
        let fields: Vec<String> = (0..200).map(|i| format!(r#""p{}":{i}"#, i % 100)).collect();
        let patch = read(&format!(r#"{{"id":"a","set":{{{}}}}}"#, fields.join(",")));
        let expected: Vec<(String, f64)> = (0..100)
            .map(|i| (format!("p{i}"), f64::from(i + 100)))
            .collect();
        assert_eq!(set_entries(&patch), expected);
    }

    /// A 10 MiB `/mutate` body (`Limits::mutate_body_bytes`) holds about a
    /// million short paths. Reading a path map costs O(1) amortised per
    /// path; a pairwise scan for repeats (n²/2 = 8·10¹⁰ comparisons here;
    /// 40 s for 80k paths in a release build) outlives nextest's 180 s
    /// termination. `liberty-value` bounds the counted work
    /// (`tests/it/scaling.rs`, `unique_entries_scale_linearly`).
    #[test]
    fn a_mutate_body_of_distinct_paths_reads_in_linear_time() {
        let n = 400_000;
        let fields: Vec<String> = (0..n).map(|i| format!(r#""p{i}":1"#)).collect();
        let patch = read(&format!(r#"{{"id":"a","inc":{{{}}}}}"#, fields.join(",")));
        assert!(
            matches!(&patch.ops[..], [PatchOp::Inc(paths)] if paths.0.len() == n),
            "{} operations",
            patch.ops.len()
        );
    }
}
