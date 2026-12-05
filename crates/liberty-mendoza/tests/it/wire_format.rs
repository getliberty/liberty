//! The flat JSON array wire format: one example per opcode, number forms, and
//! malformed input.

use liberty_mendoza::{Error, Op, OpKind, Patch};
use liberty_value::Value as OValue;
use serde_json::{Value, json};

use crate::documents::value;

fn every_op() -> Vec<Op> {
    vec![
        Op::Value(value(&json!({"a": [1]}))),
        Op::Copy,
        Op::Blank,
        Op::ReturnIntoArray,
        Op::ReturnIntoObject("k".into()),
        Op::ReturnIntoObjectSameKey,
        Op::PushField(1),
        Op::PushElement(2),
        Op::PushParent(3),
        Op::Pop,
        Op::PushFieldCopy(4),
        Op::PushFieldBlank(5),
        Op::PushElementCopy(6),
        Op::PushElementBlank(7),
        Op::ReturnIntoObjectPop("p".into()),
        Op::ReturnIntoObjectSameKeyPop,
        Op::ReturnIntoArrayPop,
        Op::ObjectSetFieldValue {
            value: OValue::from(30),
            key: "age".into(),
        },
        Op::ObjectCopyField(8),
        Op::ObjectDeleteField(9),
        Op::ArrayAppendValue(OValue::Null),
        Op::ArrayAppendSlice { left: 0, right: 2 },
        Op::StringAppendString("s".into()),
        Op::StringAppendSlice { left: 1, right: 3 },
    ]
}

fn every_op_wire() -> Value {
    json!([
        0, {"a": [1]}, 1, 2, 3, 4, "k", 5, 6, 1, 7, 2, 8, 3, 9, 10, 4, 11, 5, 12, 6, 13, 7,
        14, "p", 15, 16, 17, 30, "age", 18, 8, 19, 9, 20, null, 21, 0, 2, 22, "s", 23, 1, 3
    ])
}

#[test]
fn opcodes_are_numbered_in_order() {
    for (expected, op) in every_op().iter().enumerate() {
        assert_eq!(usize::from(op.opcode()), expected);
    }
}

#[test]
fn op_kinds_follow_the_table() {
    assert_eq!(OpKind::ALL.len(), 24);
    for (op, &kind) in every_op().iter().zip(OpKind::ALL) {
        assert_eq!(op.kind(), kind);
        assert_eq!(OpKind::from_opcode(kind.opcode()), Some(kind));
        assert!(format!("{op:?}").starts_with(kind.name()), "{op:?}");
    }
    assert_eq!(OpKind::from_opcode(24), None);
}

#[test]
fn every_op_encodes_to_the_documented_wire_form() {
    let patch = Patch::new(every_op());
    assert_eq!(patch.to_json(), every_op_wire());
    assert_eq!(serde_json::to_value(&patch).ok(), Some(every_op_wire()));
}

#[test]
fn every_op_decodes_from_its_wire_form() {
    let wire = every_op_wire();
    assert_eq!(Patch::from_json(&wire), Ok(Patch::new(every_op())));
    let parsed: Patch = serde_json::from_str(&wire.to_string()).expect("deserializes");
    assert_eq!(parsed, Patch::new(every_op()));
}

#[test]
fn format_doc_example_decodes() {
    let patch: Patch = serde_json::from_str(r#"[19, 0, 10, 0, 14, "name"]"#).expect("parses");
    assert_eq!(
        patch.ops(),
        [
            Op::ObjectDeleteField(0),
            Op::PushFieldCopy(0),
            Op::ReturnIntoObjectPop("name".into()),
        ]
    );
}

#[test]
fn empty_patch_is_an_empty_array() {
    assert_eq!(Patch::default().to_json(), json!([]));
    assert_eq!(Patch::from_json(&json!([])), Ok(Patch::default()));
}

#[test]
fn integral_floats_are_accepted_as_integers() {
    assert_eq!(
        Patch::from_json(&json!([21.0, 1.0, 2.0])),
        Ok(Patch::new(vec![Op::ArrayAppendSlice { left: 1, right: 2 }]))
    );
}

#[test]
fn malformed_patches_are_rejected() {
    let cases = [
        (json!({}), Error::NotAnArray),
        (json!([99]), Error::UnknownOpcode("99".into())),
        (json!([24]), Error::UnknownOpcode("24".into())),
        (json!(["0"]), Error::UnknownOpcode("\"0\"".into())),
        (json!([1.5]), Error::UnknownOpcode("1.5".into())),
        (json!([-1]), Error::UnknownOpcode("-1".into())),
        (json!([0]), Error::MissingParameter { op: OpKind::Value }),
        (
            json!([21, 0]),
            Error::MissingParameter {
                op: OpKind::ArrayAppendSlice,
            },
        ),
        (
            json!([6, -1]),
            Error::ExpectedUint {
                op: OpKind::PushField,
                found: "-1".into(),
            },
        ),
        (
            json!([6, 0.5]),
            Error::ExpectedUint {
                op: OpKind::PushField,
                found: "0.5".into(),
            },
        ),
        (
            json!([4, 1]),
            Error::ExpectedString {
                op: OpKind::ReturnIntoObject,
                found: "1".into(),
            },
        ),
    ];
    for (wire, expected) in cases {
        assert_eq!(Patch::from_json(&wire), Err(expected), "{wire}");
    }
}

#[test]
fn deserialize_reports_decode_errors() {
    let err = serde_json::from_str::<Patch>("[99]").expect_err("must fail");
    assert!(err.to_string().contains("unknown opcode: 99"), "{err}");
}
