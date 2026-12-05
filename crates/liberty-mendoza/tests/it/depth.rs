//! The nesting limit: `create_patch` refuses documents nested deeper than
//! `MAX_DEPTH` (which only values built in code can be: parsing refuses
//! them), and `apply_patch` never builds one.

use liberty_mendoza::{
    Error, MAX_DEPTH, Op, Patch, apply_patch, create_double_patch, create_patch,
};
use liberty_value::{Array, Object, Value};

/// Nests `value` in `depth` arrays, built in code (no depth check).
fn nested(depth: usize, value: Value) -> Value {
    (0..depth).fold(value, |inner, _| Value::Array(Array::from(vec![inner])))
}

fn too_deep<T>() -> Result<T, Error> {
    Err(Error::TooDeep { limit: MAX_DEPTH })
}

#[test]
fn documents_that_parse_are_never_too_deep() {
    let text = |depth: usize| format!("{}1{}", "[".repeat(depth), "]".repeat(depth));
    assert!(
        text(MAX_DEPTH + 1).parse::<Value>().is_err(),
        "parsing refuses what create_patch refuses"
    );
    let left: Value = text(MAX_DEPTH).parse().expect("within the limit");
    let right = nested(MAX_DEPTH, Value::from(2));
    let patch = create_patch(&left, &right).expect("within the depth limit");
    let applied = apply_patch(&left, &patch).expect("applies");
    assert!(applied.same_as(&right));
}

#[test]
fn deeper_documents_are_refused() {
    let deep = nested(MAX_DEPTH + 1, Value::from(1));
    let shallow = Value::from(1);
    assert_eq!(create_patch(&deep, &shallow), too_deep());
    assert_eq!(create_patch(&shallow, &deep), too_deep());
    assert_eq!(create_double_patch(&shallow, &deep), too_deep());
}

#[test]
fn a_patch_cannot_build_a_document_deeper_than_the_limit() {
    // Blank, then wrap it in arrays one level per pair of operations.
    let wrap = |levels: usize| {
        let mut ops = vec![Op::Blank];
        ops.extend((0..levels).flat_map(|_| [Op::Blank, Op::ArrayAppendValue(Value::Null)]));
        ops.extend((0..levels).map(|_| Op::ReturnIntoArray));
        Patch::new(ops)
    };
    let fits = apply_patch(&Value::Null, &wrap(MAX_DEPTH - 1)).expect("within the limit");
    assert!(fits.as_array().is_some());
    assert!(apply_patch(&Value::Null, &wrap(MAX_DEPTH + 5)).is_err());
}

#[test]
fn a_patch_value_deeper_than_the_limit_is_refused() {
    let deep = nested(MAX_DEPTH + 1, Value::Null);
    let set = Patch::new(vec![Op::ObjectSetFieldValue {
        value: deep.clone(),
        key: "a".into(),
    }]);
    assert_eq!(
        apply_patch(&Value::Null, &set).err(),
        too_deep::<()>().err()
    );
    assert_eq!(
        apply_patch(&Value::Null, &Patch::new(vec![Op::Value(deep)])).err(),
        too_deep::<()>().err()
    );
}

#[test]
fn moving_a_left_value_deeper_is_measured() {
    // The left value nests 2 levels at depth 1; wrapping it in
    // `MAX_DEPTH - 3` new levels keeps the result at `MAX_DEPTH`, one more
    // goes over. The bound alone cannot tell: the result is measured.
    let left = Value::Array(Array::from(vec![nested(2, Value::Null)]));
    let wrapped = |levels: usize| {
        let mut ops = vec![Op::Blank];
        ops.extend((0..levels).map(|_| Op::Blank));
        ops.push(Op::PushElementCopy(0));
        ops.extend((0..=levels).map(|_| Op::ReturnIntoArray));
        Patch::new(ops)
    };
    assert!(apply_patch(&left, &wrapped(MAX_DEPTH - 3)).is_ok());
    assert_eq!(
        apply_patch(&left, &wrapped(MAX_DEPTH - 2)).err(),
        too_deep::<()>().err()
    );
}

#[test]
fn a_too_deep_subtree_both_sides_share_gives_a_valid_patch_or_an_error() {
    // Built in code, so no parser refused it; shared, so the differ never
    // enters it. It must still finish, with bounded recursion.
    for depth in [MAX_DEPTH, MAX_DEPTH + 1, MAX_DEPTH + 40] {
        let mut left = Value::Object(Object::new());
        if let Value::Object(root) = &mut left {
            root.insert("deep", nested(depth, Value::from(1)));
            root.insert("x", Value::from(1));
        }
        let mut right = left.clone();
        if let Value::Object(root) = &mut right {
            root.insert("x", Value::from(2));
        }
        match create_patch(&left, &right) {
            Ok(patch) => match apply_patch(&left, &patch) {
                Ok(applied) => assert!(applied.same_as(&right), "depth {depth}"),
                Err(error) => assert_eq!(error, Error::TooDeep { limit: MAX_DEPTH }),
            },
            Err(error) => assert_eq!(error, Error::TooDeep { limit: MAX_DEPTH }),
        }
    }
}
