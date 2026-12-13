//! The per-kind write-grant matrix of audit `api/mutate-grant-gate` (human
//! review: auth): every mutation kind and document action kind on
//! `/data/mutate` and `/data/actions` is checked against its own permission
//! (`create` for a document that comes into being, `update` for one that
//! changes or goes) and the role's GROQ filter on the document before (an
//! update or delete) and after (a create or update). No dataset-wide
//! "create and update" admission: a create-only or update-only role writes
//! what its filter grants. One refused write refuses the whole
//! transaction. Each matrix runs for a session and for a robot token
//! holding the same custom role.
//!
//! - `mutations`: `create`, `createOrReplace`, `createIfNotExists`,
//!   `patch`, `delete` (by id and by query), and atomicity.
//! - `actions`: `publish`, `unpublish`, `discard`, `delete`, `edit`,
//!   `replaceDraft`, `version.create`, `version.discard`,
//!   `version.replace`, `version.unpublish`.
//! - `matrix`: the callers, documents and verdicts both share.

mod actions;
mod matrix;
mod mutations;
