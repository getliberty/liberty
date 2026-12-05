//! Edits by path copying, as an editor makes them: the edited version
//! shares the storage of every untouched subtree with the original
//! ([`Value::ptr_eq`]), which is what the differ's shared-subtree shortcut
//! sees in production.

use liberty_value::{Array, Object, Value};

use super::Dice;

/// `{a: [], x: 1}` and a copy with `x` set and `y` sharing `a`'s storage:
/// the shortcut copies `a` where the plain differ writes the whole root.
pub(crate) fn sibling_copy() -> (Value, Value) {
    let mut left = Value::Object(Object::new());
    if let Value::Object(root) = &mut left {
        root.insert("a", Value::Array(Array::new()));
        root.insert("x", Value::from(1));
    }
    let mut right = left.clone();
    let a = left.get("a").cloned();
    if let (Value::Object(root), Some(a)) = (&mut right, a) {
        root.insert("x", Value::from(2));
        root.insert("y", a);
    }
    (left, right)
}

/// `value` with random edits by path copying: fields dropped, added or
/// copied from a sibling under a new key; elements dropped, duplicated,
/// inserted or edited; scalars replaced.
pub(crate) fn edit(value: &Value, dice: &mut Dice) -> Value {
    edit_at(value, dice, 0)
}

fn edit_at(value: &Value, dice: &mut Dice, depth: usize) -> Value {
    let mut out = value.clone();
    match &mut out {
        Value::Object(object) if !object.is_empty() => {
            for _ in 0..=dice.index(2) {
                let at = dice.index(object.len());
                match dice.roll(5) {
                    0 => {
                        let key = object
                            .get_index(at)
                            .map(|(k, _)| k.clone())
                            .expect("in range");
                        object.shift_remove(&key);
                    }
                    1 => {
                        object.insert(format!("k{}", dice.roll(5)), Value::from("x"));
                    }
                    2 => {
                        // A sibling under a new key: one storage, two places.
                        let sibling = object.get_index(at).map(|(_, v)| v.clone());
                        if let Some(sibling) = sibling {
                            object.insert(format!("copy{}", dice.roll(5)), sibling);
                        }
                    }
                    _ => {
                        if let Some(child) = object.get_index_mut(at) {
                            *child = edit_at(&child.clone(), dice, depth + 1);
                        }
                    }
                }
                if object.is_empty() {
                    break;
                }
            }
        }
        Value::Array(items) if !items.is_empty() => {
            for _ in 0..=dice.index(2) {
                let at = dice.index(items.len());
                match dice.roll(5) {
                    0 => {
                        items.remove(at);
                    }
                    1 => {
                        let copy = items.get(dice.index(items.len())).cloned();
                        if let Some(copy) = copy {
                            items.insert(at, copy).expect("in range");
                        }
                    }
                    2 => items.insert(at, Value::from(7)).expect("in range"),
                    _ => {
                        if let Some(child) = items.get_mut(at) {
                            *child = edit_at(&child.clone(), dice, depth + 1);
                        }
                    }
                }
                if items.is_empty() {
                    break;
                }
            }
        }
        Value::String(_) | Value::Number(_) | Value::Bool(_) | Value::Null
            if depth == 0 || dice.roll(2) == 0 =>
        {
            out = Value::from("edited");
        }
        _ => {}
    }
    out
}
