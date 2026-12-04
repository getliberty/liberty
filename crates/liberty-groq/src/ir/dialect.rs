//! The IR's per-node dialect choices: what lowering picks from the GROQ
//! version for constructs whose meaning differs between GROQ 1.x and legacy
//! GROQ. Evaluation reads only
//! these, never the version.

use crate::value::Value;

/// What an object attribute whose value is null becomes, chosen at
/// lowering from the GROQ version.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NullAttribute {
    /// GROQ 1.x: the key is set to null.
    Keep,
    /// Legacy GROQ: the key is left out.
    Omit,
}

/// What `[n]` on an array of arrays is, chosen at lowering.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NestedElement {
    /// GROQ 1.x: the element at `n`, as for any array.
    Index,
    /// Legacy GROQ outside every filter and projection: an array whose elements are all arrays
    /// yields its first element, whatever `n` is.
    First,
}

/// What a projection (`base{…}`) of a value that is not an object is,
/// chosen at lowering from the GROQ version.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NonObject {
    /// GROQ 1.x: null.
    Null,
    /// Legacy GROQ inside a filter or projection: null stays null; any other value is
    /// projected with `@` bound to it.
    ProjectUnlessNull,
    /// Legacy GROQ outside every filter and projection: every value,
    /// null included, is projected with `@` bound to it.
    Project,
}

impl NonObject {
    /// Whether a projection projects `base`: an object always; another
    /// value as this choice says. `O(1)`.
    pub(crate) fn projects(self, base: &Value) -> bool {
        match (base, self) {
            (Value::Object(_), _) | (_, Self::Project) => true,
            (Value::Null, _) | (_, Self::Null) => false,
            (_, Self::ProjectUnlessNull) => true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::NonObject;
    use crate::value::{Object, Value};

    #[test]
    fn objects_are_projected_and_other_values_as_the_dialect_says() {
        let object = Value::object(Object::default());
        let cases = [
            (NonObject::Null, [true, false, false]),
            (NonObject::ProjectUnlessNull, [true, false, true]),
            (NonObject::Project, [true, true, true]),
        ];
        for (choice, expected) in cases {
            let got = [&object, &Value::Null, &Value::from(1.0)].map(|base| choice.projects(base));
            assert_eq!(got, expected, "{choice:?}");
        }
    }
}
