//! The fixture patches applied by path copying (`liberty_value::Value`)
//! and in place on today's `serde_json::Value`. Paths that do not resolve
//! are skipped by both.

use liberty_value::{Array, Value};

use crate::fixture::{Op, OpKind, Seg};

/// Applies `ops` to `doc`, copying only shared containers on each path.
pub(crate) fn value(doc: &mut Value, ops: &[Op<Value>]) {
    for op in ops {
        if let Some((last, parents)) = op.path.split_last()
            && let Some(parent) = parents.iter().try_fold(&mut *doc, child_mut)
        {
            apply_at(parent, last, &op.kind);
        }
    }
}

fn child_mut<'a>(node: &'a mut Value, seg: &Seg) -> Option<&'a mut Value> {
    match (node, seg) {
        (Value::Object(object), Seg::Field(name)) => object.get_mut(name),
        (Value::Array(items), seg) => {
            let at = position(items, seg)?;
            items.get_mut(at)
        }
        _ => None,
    }
}

fn apply_at(node: &mut Value, last: &Seg, kind: &OpKind<Value>) {
    match (kind, node, last) {
        (OpKind::Set(v), Value::Object(object), Seg::Field(name)) => {
            object.insert(name.as_str(), v.clone());
        }
        (OpKind::SetIfMissing(v), Value::Object(object), Seg::Field(name)) => {
            if object.get(name).is_none() {
                object.insert(name.as_str(), v.clone());
            }
        }
        (OpKind::Set(v), Value::Array(items), seg) => {
            if let Some(slot) = position(items, seg).and_then(|at| items.get_mut(at)) {
                *slot = v.clone();
            }
        }
        (OpKind::Unset, Value::Object(object), Seg::Field(name)) => {
            object.shift_remove(name);
        }
        (OpKind::Unset, Value::Array(items), seg) => {
            if let Some(at) = position(items, seg) {
                items.remove(at);
            }
        }
        (OpKind::Inc(by), node, seg) => {
            if let Some(Value::Number(n)) = child_mut(node, seg) {
                *n += by;
            }
        }
        (OpKind::InsertAfter(new), Value::Array(items), seg) => {
            if let Some(at) = position(items, seg) {
                for (offset, item) in new.iter().enumerate() {
                    items
                        .insert(at + 1 + offset, item.clone())
                        .expect("in range");
                }
            }
        }
        _ => {}
    }
}

/// The index an array step names, found without copying anything.
fn position(items: &Array, seg: &Seg) -> Option<usize> {
    match seg {
        Seg::Index(i) => index(*i, items.len()),
        Seg::Key(key) => items
            .iter()
            .position(|item| item.get("_key").and_then(Value::as_str) == Some(key)),
        Seg::Field(_) => None,
    }
}

fn index(i: isize, len: usize) -> Option<usize> {
    let signed = isize::try_from(len).ok()?;
    let at = if i < 0 { signed + i } else { i };
    usize::try_from(at).ok().filter(|at| *at < len)
}

/// The same patch on `serde_json::Value`, in place.
pub(crate) fn json(doc: &mut serde_json::Value, ops: &[Op<serde_json::Value>]) {
    use serde_json::Value as Json;
    fn child<'a>(node: &'a mut Json, seg: &Seg) -> Option<&'a mut Json> {
        match (node, seg) {
            (Json::Object(map), Seg::Field(name)) => map.get_mut(name),
            (Json::Array(items), seg) => {
                let at = json_position(items, seg)?;
                items.get_mut(at)
            }
            _ => None,
        }
    }
    for op in ops {
        let Some((last, parents)) = op.path.split_last() else {
            continue;
        };
        let Some(node) = parents.iter().try_fold(&mut *doc, child) else {
            continue;
        };
        match (&op.kind, node, last) {
            (OpKind::Set(v), Json::Object(map), Seg::Field(name)) => {
                map.insert(name.clone(), v.clone());
            }
            (OpKind::SetIfMissing(v), Json::Object(map), Seg::Field(name)) => {
                map.entry(name.clone()).or_insert_with(|| v.clone());
            }
            (OpKind::Set(v), Json::Array(items), seg) => {
                if let Some(slot) = json_position(items, seg).and_then(|at| items.get_mut(at)) {
                    *slot = v.clone();
                }
            }
            (OpKind::Unset, Json::Object(map), Seg::Field(name)) => {
                map.shift_remove(name);
            }
            (OpKind::Unset, Json::Array(items), seg) => {
                if let Some(at) = json_position(items, seg) {
                    items.remove(at);
                }
            }
            (OpKind::Inc(by), node, seg) => {
                if let Some(Json::Number(n)) = child(node, seg)
                    && let Some(sum) = n
                        .as_f64()
                        .and_then(|n| serde_json::Number::from_f64(n + by))
                {
                    *n = sum;
                }
            }
            (OpKind::InsertAfter(new), Json::Array(items), seg) => {
                if let Some(at) = json_position(items, seg) {
                    items.splice((at + 1)..=at, new.iter().cloned());
                }
            }
            _ => {}
        }
    }
}

fn json_position(items: &[serde_json::Value], seg: &Seg) -> Option<usize> {
    match seg {
        Seg::Index(i) => index(*i, items.len()),
        Seg::Key(key) => items
            .iter()
            .position(|item| item.get("_key").and_then(|k| k.as_str()) == Some(key)),
        Seg::Field(_) => None,
    }
}
