//! Operations as the differ drafts them: borrowing values and keys from the
//! right document, so candidate patches that lose cost no clones. Only the
//! winning patch is turned into owned [`Op`]s.

use liberty_value::{Str, Value};

use crate::Op;

#[derive(Clone, Copy)]
pub(super) enum Draft<'a> {
    Blank,
    PushFieldCopy(usize),
    PushFieldBlank(usize),
    PushElementCopy(usize),
    PushElementBlank(usize),
    ReturnIntoObjectPop(&'a str),
    ReturnIntoObjectSameKeyPop,
    ReturnIntoArrayPop,
    ObjectSetFieldValue(&'a Value, &'a str),
    ObjectCopyField(usize),
    ObjectDeleteField(usize),
    ArrayAppendValue(&'a Value),
    ArrayAppendSlice(usize, usize),
    StringAppendString(&'a str),
    StringAppendSlice(usize, usize),
}

impl Draft<'_> {
    pub(super) fn to_op(self) -> Op {
        match self {
            Draft::Blank => Op::Blank,
            Draft::PushFieldCopy(i) => Op::PushFieldCopy(i),
            Draft::PushFieldBlank(i) => Op::PushFieldBlank(i),
            Draft::PushElementCopy(i) => Op::PushElementCopy(i),
            Draft::PushElementBlank(i) => Op::PushElementBlank(i),
            Draft::ReturnIntoObjectPop(key) => Op::ReturnIntoObjectPop(Str::new(key)),
            Draft::ReturnIntoObjectSameKeyPop => Op::ReturnIntoObjectSameKeyPop,
            Draft::ReturnIntoArrayPop => Op::ReturnIntoArrayPop,
            Draft::ObjectSetFieldValue(value, key) => Op::ObjectSetFieldValue {
                value: value.clone(),
                key: Str::new(key),
            },
            Draft::ObjectCopyField(i) => Op::ObjectCopyField(i),
            Draft::ObjectDeleteField(i) => Op::ObjectDeleteField(i),
            Draft::ArrayAppendValue(value) => Op::ArrayAppendValue(value.clone()),
            Draft::ArrayAppendSlice(left, right) => Op::ArrayAppendSlice { left, right },
            Draft::StringAppendString(s) => Op::StringAppendString(Str::new(s)),
            Draft::StringAppendSlice(left, right) => Op::StringAppendSlice { left, right },
        }
    }
}
