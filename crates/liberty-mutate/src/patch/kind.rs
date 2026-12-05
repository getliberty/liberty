//! The patch operations, listed once. The [`patch_ops!`] table below is the
//! only place an operation is named: it yields [`PatchOpKind`] (with its
//! wire key and application order), [`PatchOp`] and the wire dispatch.
//! Adding an operation is one row here plus its implementation in `ops/`.

use liberty_value::Value;
use serde::de::MapAccess;

use crate::patch::model::{InsertOp, PathMap};
use crate::semantics::Semantics;

/// Generates the operation kinds, the operation enum and the dispatch from
/// one table: `Variant(payload) = "wireKey", rank;`, in wire order. `rank`
/// is the position in the [`Semantics::ContentLake`] application order.
macro_rules! patch_ops {
    ($( $(#[$doc:meta])* $kind:ident($payload:ty) = $key:literal, $rank:literal; )+) => {
        /// The kind of a patch operation, without its payload.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum PatchOpKind {
            $( $(#[$doc])* $kind, )+
        }

        impl PatchOpKind {
            /// Every kind, in wire order.
            pub const ALL: &'static [Self] = &[$(Self::$kind),+];

            /// The wire key (`set`, `setIfMissing`, ...).
            pub fn key(self) -> &'static str {
                match self {
                    $( Self::$kind => $key, )+
                }
            }

            /// The kind a wire key names.
            pub fn from_key(key: &str) -> Option<Self> {
                match key {
                    $( $key => Some(Self::$kind), )+
                    _ => None,
                }
            }

            /// The position in the [`Semantics::ContentLake`] order.
            fn lake_rank(self) -> u8 {
                match self {
                    $( Self::$kind => $rank, )+
                }
            }
        }

        /// One patch operation, serialized as a single-key object such as
        /// `{"set": {"title": "Hi"}}` or
        /// `{"insert": {"after": "tags[-1]", "items": ["x"]}}`.
        #[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
        pub enum PatchOp {
            $( $(#[$doc])* #[serde(rename = $key)] $kind($payload), )+
        }

        impl PatchOp {
            /// The kind of the operation.
            pub fn kind(&self) -> PatchOpKind {
                match self {
                    $( Self::$kind(_) => PatchOpKind::$kind, )+
                }
            }

            /// Reads the value of a patch key of `kind` from the wire.
            pub(crate) fn read<'de, A: MapAccess<'de>>(
                kind: PatchOpKind,
                access: &mut A,
            ) -> Result<Self, A::Error> {
                Ok(match kind {
                    $( PatchOpKind::$kind => Self::$kind(access.next_value()?), )+
                })
            }
        }
    };
}

patch_ops! {
    /// Sets values, creating missing objects along the path.
    Set(PathMap<Value>) = "set", 0;
    /// Sets values only where the attribute is missing.
    SetIfMissing(PathMap<Value>) = "setIfMissing", 1;
    /// Removes attributes or array elements.
    Unset(Vec<String>) = "unset", 2;
    /// Inserts array items relative to an anchor.
    Insert(InsertOp) = "insert", 6;
    /// Adds to numbers.
    Inc(PathMap<f64>) = "inc", 4;
    /// Subtracts from numbers.
    Dec(PathMap<f64>) = "dec", 5;
    /// Applies diff-match-patch patch text to strings.
    DiffMatchPatch(PathMap<String>) = "diffMatchPatch", 3;
}

impl PatchOpKind {
    /// Position in the application order.
    ///
    /// * [`Semantics::ContentLake`]: `set`, `setIfMissing`, `unset`,
    ///   `diffMatchPatch`, `inc`, `dec`, `insert`. The HTTP reference
    ///   documents this order without `diffMatchPatch`, which goes after
    ///   `unset` here (unverified: settle with reference-oracle cases
    ///   `order-set-setIfMissing` and `order-diffMatchPatch`).
    /// * [`Semantics::MutatorJs`]: the same with `setIfMissing` before
    ///   `set` (the order `Patcher` parses them in).
    pub fn rank(self, semantics: Semantics) -> u8 {
        if semantics.sets_before_set_if_missing() {
            return self.lake_rank();
        }
        match self {
            Self::Set => Self::SetIfMissing.lake_rank(),
            Self::SetIfMissing => Self::Set.lake_rank(),
            Self::Unset | Self::Insert | Self::Inc | Self::Dec | Self::DiffMatchPatch => {
                self.lake_rank()
            }
        }
    }
}

impl PatchOp {
    /// The wire key of the operation.
    pub fn key(&self) -> &'static str {
        self.kind().key()
    }

    /// Position in the application order: [`PatchOpKind::rank`].
    pub fn rank(&self, semantics: Semantics) -> u8 {
        self.kind().rank(semantics)
    }
}

#[cfg(test)]
mod tests {
    use super::PatchOpKind;
    use crate::Semantics;

    #[test]
    fn keys_round_trip_and_ranks_are_a_permutation() {
        for semantics in [Semantics::MutatorJs, Semantics::ContentLake] {
            let mut ranks: Vec<u8> = PatchOpKind::ALL.iter().map(|k| k.rank(semantics)).collect();
            ranks.sort_unstable();
            assert_eq!(ranks, [0, 1, 2, 3, 4, 5, 6]);
        }
        for &kind in PatchOpKind::ALL {
            assert_eq!(PatchOpKind::from_key(kind.key()), Some(kind));
        }
        assert_eq!(PatchOpKind::from_key("merge"), None);
    }
}
