//! An independent reference applier for `apply_patch`: the plain
//! interpreter the crate shipped before owned apply (commit 699f538), which
//! borrows the left document and copies every untouched subtree. It was
//! validated against the Go and mendoza-js fixtures; it is kept here so the
//! structurally shared machinery is compared against something that does
//! not share its code.

mod input;
mod key_order;
mod machine;
mod object;
mod output;
mod slot;

pub(crate) use machine::apply_patch;
