//! Expansion: one function per behaviour, each turning one action into
//! mutations through the view. Actions that share a behaviour share its
//! function (`discard` and `version.discard`, `create` and
//! `version.create` form A).
//!
//! - `dispatch`: [`expand_actions`] and the action → behaviour table.
//! - `create`: create, copy or replace a draft or version.
//! - `edit`: patch a draft or version, copying it from published first.
//! - `publish`: draft or version → published.
//! - `unpublish`: published → draft; mark a version for unpublishing.
//! - `delete`: delete a document family; discard a draft or version.

mod create;
mod delete;
mod dispatch;
mod edit;
mod publish;
mod unpublish;

pub use dispatch::expand_actions;
