//! Proptest strategies for documents and patches.

mod json;
mod path_copy;
mod sanity;

pub(crate) use json::{Dice, json, number, pair, wire_patch};
pub(crate) use path_copy::{edit, sibling_copy};
pub(crate) use sanity::{Edited, reference_list_pair, sanity_edits, sanity_pair};
