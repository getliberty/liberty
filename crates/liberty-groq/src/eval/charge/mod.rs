//! What one evaluation is charged: its [`Budget`] of steps, live outputs
//! and bytes (`budget`), and what each operation reads and builds, charged
//! before it runs (`cost`, from the size of its input: `shape`), and the
//! memory it may keep for reuse without failing (`share`).

mod budget;
mod cost;
mod shape;
mod share;

pub(crate) use budget::{Budget, Held, OutputMark, UNITS_PER_STEP};
pub(crate) use cost::{
    binary, compared_bytes, costs, probe_bytes, read_steps, text_bytes, work_steps,
};
pub(crate) use shape::Shape;
pub(crate) use share::Share;
