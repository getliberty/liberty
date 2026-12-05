//! The 24 Mendoza operations: opcode, name, wire parameters. The one table
//! the operation enum, its opcodes, names and wire (de)coding come from.

use liberty_value::{Str, Value};

use super::macros::opcodes;

opcodes! {
    /// 0: push a JSON value onto the output stack.
    0 Value value (Value);
    /// 1: push the input value onto the output stack.
    1 Copy none;
    /// 2: push an empty value (null until written as an object, array or string).
    2 Blank none;
    /// 3: pop the output value and append it to the array below it.
    3 ReturnIntoArray none;
    /// 4: pop the output value and store it under the key in the object below it.
    4 ReturnIntoObject string (Str);
    /// 5: like `ReturnIntoObject`, with the key the input value was entered by.
    5 ReturnIntoObjectSameKey none;
    /// 6: push the field at the sorted key index of the input object.
    6 PushField uint (usize);
    /// 7: push the element at the index of the input array.
    7 PushElement uint (usize);
    /// 8: push an ancestor of the input value (0 is the parent).
    8 PushParent uint (usize);
    /// 9: pop the input stack.
    9 Pop none;
    /// 10: `PushField` + `Copy`.
    10 PushFieldCopy uint (usize);
    /// 11: `PushField` + `Blank`.
    11 PushFieldBlank uint (usize);
    /// 12: `PushElement` + `Copy`.
    12 PushElementCopy uint (usize);
    /// 13: `PushElement` + `Blank`.
    13 PushElementBlank uint (usize);
    /// 14: `ReturnIntoObject` + `Pop`.
    14 ReturnIntoObjectPop string (Str);
    /// 15: `ReturnIntoObjectSameKey` + `Pop`.
    15 ReturnIntoObjectSameKeyPop none;
    /// 16: `ReturnIntoArray` + `Pop`.
    16 ReturnIntoArrayPop none;
    /// 17: `Value` + `ReturnIntoObject`; on the wire the value comes before the key.
    17 ObjectSetFieldValue value_key {
        /// The value to store.
        value: Value,
        /// The key to store it under.
        key: Str,
    };
    /// 18: `PushField` + `Copy` + `ReturnIntoObjectSameKey` + `Pop`.
    18 ObjectCopyField uint (usize);
    /// 19: delete the field (by sorted key index of the input) from the output object.
    19 ObjectDeleteField uint (usize);
    /// 20: append a JSON value to the output array.
    20 ArrayAppendValue value (Value);
    /// 21: append `input[left..right]` to the output array.
    21 ArrayAppendSlice range {
        /// Inclusive start index.
        left: usize,
        /// Exclusive end index.
        right: usize,
    };
    /// 22: append a string to the output string.
    22 StringAppendString string (Str);
    /// 23: append `input[left..right]` (UTF-8 byte offsets) to the output string.
    23 StringAppendSlice range {
        /// Inclusive start byte offset.
        left: usize,
        /// Exclusive end byte offset.
        right: usize,
    };
}

impl std::fmt::Display for OpKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}
