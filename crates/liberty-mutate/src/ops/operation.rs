//! An operation on one path, dispatched to its implementation.

use liberty_value::Value;

use crate::context::Context;
use crate::dmp::DmpPatch;
use crate::error::Fault;
use crate::ops::leaf::{dmp, inc};
use crate::ops::{insert, set, set_if_missing, unset};
use crate::patch::InsertPosition;
use crate::path::Expr;

/// One operation on one path, ready to apply.
#[derive(Debug, Clone)]
pub(crate) enum Operation {
    Set(Value),
    SetIfMissing(Value),
    Unset,
    Insert(InsertPosition, Vec<Value>),
    Inc(f64),
    DiffMatchPatch(Vec<DmpPatch>),
}

impl Operation {
    /// `set` and `setIfMissing` create missing objects on their way down.
    pub(crate) fn creates_path(&self) -> bool {
        matches!(self, Self::Set(_) | Self::SetIfMissing(_))
    }

    /// Applies the operation to `targets` within `value`.
    pub(crate) fn apply(
        &self,
        targets: &[Expr],
        value: Value,
        ctx: &mut Context,
    ) -> Result<Value, Fault> {
        match self {
            Self::Set(new) => set::apply(targets, value, new, ctx),
            Self::SetIfMissing(new) => set_if_missing::apply(targets, value, new, ctx),
            Self::Unset => unset::apply(targets, value, ctx),
            Self::Insert(position, items) => insert::apply(targets, value, *position, items, ctx),
            Self::Inc(delta) => inc::apply(targets, value, *delta, ctx),
            Self::DiffMatchPatch(patches) => dmp::apply(targets, value, patches, ctx),
        }
    }
}
