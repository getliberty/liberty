//! The Sanity document patch engine: a port of `@sanity/mutator`, with
//! a policy for the places where Sanity's server behaves differently.
//!
//! A [`Patch`] is the `patch` object of a Sanity mutation. Compile it once,
//! apply it to any number of documents:
//!
//! ```
//! use liberty_mutate::{Patch, Semantics, apply};
//! use liberty_value::Value;
//!
//! let doc: Value = r#"{"_id": "a", "title": "Hi", "tags": ["x"], "views": 1}"#.parse()?;
//! let patch: Patch = serde_json::from_str(r#"{
//!     "id": "a",
//!     "set": {"title": "Hello"},
//!     "inc": {"views": 1},
//!     "insert": {"after": "tags[-1]", "items": ["y"]}
//! }"#)?;
//! let compiled = patch.compile()?;
//! // `doc.clone()` is O(1): the original is kept, and the result shares
//! // every subtree the patch did not touch with it.
//! let patched = apply(doc.clone(), &compiled, Semantics::ContentLake)?;
//! assert_eq!(
//!     patched.to_json_string(),
//!     r#"{"_id":"a","title":"Hello","tags":["x","y"],"views":2}"#
//! );
//! assert_eq!(doc.get("title").and_then(Value::as_str), Some("Hi"));
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Transactions
//!
//! [`plan_transaction`] applies the [`Mutation`]s of one `/data/mutate`
//! transaction in order to a view of the documents they touch, read once
//! each through the caller's [`TxnSource`] (the store, over one snapshot),
//! and returns a [`TxnPlan`]: one write per changed document (with the
//! original it replaces) and the results, each naming its mutation. Query
//! selections go through the same port and see the transaction so far.
//! The caller supplies the clock and randomness ([`TxnContext`],
//! [`IdGenerator`]). Cost: O(total patch work + documents touched), and a
//! constant number of allocations per transaction beyond the patches
//! (`benches/mutate/transaction_budget.rs`). [`decode_mutations`] turns a
//! request's mutation objects into [`Mutation`]s; a [`Mutation`]'s
//! `Serialize` writes it back as one (the log of an actions request).
//!
//! # Paths
//!
//! Operations address values with mutator paths ([`Path`]): attributes
//! (`a.b`, `['odd-name']`), indices (`[0]`, `[-1]`), ranges (`[1:3]`),
//! unions (`[a,b]`, `[0,2]`), filters (`[_key=="k"]`, `[@ > 5]`,
//! `[asset._ref?]`) and recursive descent (`..title`).
//!
//! # Semantics
//!
//! [`Semantics::MutatorJs`] is exactly `@sanity/mutator` 6.26.0, quirks
//! included; every recorded fixture runs under it. [`Semantics::ContentLake`]
//! is the server and the default. Where they differ, the Content Lake
//! behaviour is *unverified* until the named case has been run against Sanity:
//!
//! * **Order.** `set` runs before `setIfMissing` (the documented order),
//!   `diffMatchPatch` after `unset` (undocumented). Unverified: settle with
//!   reference-oracle cases `order-set-setIfMissing` and
//!   `order-diffMatchPatch`.
//! * **Each location once.** A step that reaches one value several ways (a
//!   range lead, a union naming it twice, `..` found in several places)
//!   changes it once; `@sanity/mutator` repeats the change. Unverified:
//!   settle with reference-oracle cases `distinct-range-lead`,
//!   `distinct-union` and `distinct-recursive`.
//! * **Ranges are clipped** to the array (one past its end for `set` and
//!   `insert`) before they are expanded, so `set a[1:6]` on three elements
//!   appends one, not three. Unverified: settle with reference-oracle case
//!   `range-clip-set`.
//! * **`inc`/`dec` overflow** to a non-finite number is an error
//!   (`@sanity/mutator` writes `null`). Unverified: settle with
//!   reference-oracle case `inc-overflow`.
//! * **Text after a complete path** (`a b`) is a path error
//!   (`@sanity/mutator` ignores it). Unverified: settle with
//!   reference-oracle case `trailing-path-text`.
//!
//! # Limits and deliberate deviations (both semantics)
//!
//! * Budgets come from [`liberty_core::Limits::DEFAULT`]`.patch`: one patch
//!   may spend `max_work` units of work (values visited, filters tested,
//!   indices expanded), a range expands to at most `max_range_indices`
//!   indices and a path nests at most `max_path_depth` levels; beyond that
//!   it fails with [`Error::Limit`] (or [`Error::PathSyntax`]).
//! * Documents nest at most [`liberty_value::MAX_DEPTH`] levels (the
//!   limit's one home): parsing enforces it, [`check_document_depth`]
//!   covers documents built in code, and applying checks wherever a patch
//!   walks or places a value.
//! * diff-match-patch has no wall-clock deadline: a deterministic step
//!   budget replaces `@sanity/mutator`'s 1 s limit, falling back to
//!   delete + insert where it runs out, as the original does on timeout.
//! * Text is Rust text: an unpaired UTF-16 surrogate a patch leaves behind
//!   becomes U+FFFD.
//! * A patch for another `_id` is an error rather than silently skipped.
//!
//! `diffMatchPatch` follows Sanity's diff-match-patch fork: patch headers
//! count UTF-8 bytes, matching and splicing work on UTF-16 code units.
//!
//! # Cost
//!
//! Documents are [`liberty_value::Value`]s. [`apply`] edits by path
//! copying: a container is copied only if another version shares it and
//! the patch changes something inside it, so keeping the original costs an
//! O(1) clone plus the copies on the changed paths (as JS shares untouched
//! subtrees). A document owned alone is edited in place. Array inserts and
//! removals are rebuilt with `Array::builder`, sharing the untouched runs:
//! O(changed + views) instead of O(n). `benches/mutate/main.rs` measures
//! owned and kept-original applies against `@sanity/mutator` (see
//! `tests/fixtures/bench/mutator.mjs`); `benches/mutate/budget.rs` gates
//! allocations and retained bytes per apply.
//!
//! The crate is pure: no I/O, no clocks, no randomness. The ported code is
//! MIT (`@sanity/mutator`) and Apache-2.0 (`@sanity/diff-match-patch`);
//! see `THIRD-PARTY-NOTICES`.

//! # Modules
//!
//! - `action`: document actions expanded into mutations.
//! - `collaboration`: Comments v2 domain model, Portable Text anchor resolver and transaction planner (CV).
//! - `patch`: the typed patch model, its wire format, compilation and application.
//! - `path`: the mutator path language (tokens, syntax tree, parser, printer).
//! - `matcher`: matching paths against values (`extract`).
//! - `ops`: one file per operation, applied to the value holding its targets.
//! - `dmp`: the patch half of diff-match-patch (text patches, fuzzy application).
//! - `context`: the state of one application (semantics, work budget).
//! - `semantics`: which reference implementation application follows.
//! - `depth`: document nesting against the one depth limit.
//! - `jsnum`: JavaScript number semantics for indices and arithmetic.
//! - `error`: the public `Error` and the internal fault the walk returns.
//! - `release`: content release state machine and pure release planner (M5).
//! - `transaction`: planning a transaction's mutations over a view of its documents.
//! - `variant`: content variant definition and document variant planner (M5).
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::todo,
    clippy::unimplemented
)]

mod action;
mod collaboration;
mod context;
mod depth;
mod dmp;
mod error;
mod jsnum;
mod matcher;
mod ops;
mod patch;
pub mod path;
mod release;
mod semantics;
mod transaction;
mod variant;

pub use action::{
    Action, ActionError, ActionErrorKind, ActionSource, DocumentFamily, Expansion, ExpectedId,
    IdField, IfExists, StoredFault, VersionAction, VersionCreate, action_families, expand_actions,
};
pub use collaboration::{
    AnchorPoint, AnchorUpdate, COMMENT_TYPE, CommentCreateInput, CommentError, CommentId,
    CommentStatus, CommentTargetCreateInput, CommentUpdateInput, PortableTextAnchor,
    ReactionShortName, ResolvedAnchor, SELECTION_END_MARKER, SELECTION_START_MARKER, StoredComment,
    plan_add_reaction, plan_create, plan_delete, plan_remove_reaction, plan_update,
    resolve_portable_text_anchor, target_document_ref,
};
pub use depth::check_document_depth;
pub use error::{ApplyFault, DmpError, Error, ErrorClass, LimitKind, Span};
pub use matcher::{PathSegment, extract, extract_with_path};
pub use patch::{
    ActionPatch, CompiledPatch, InsertOp, InsertPosition, Patch, PatchOp, PatchOpKind, PathMap,
    Report, Target, apply, apply_patch, apply_patches, apply_with_report,
};
pub use path::Path;
pub use release::{
    ReleaseAction, ReleaseActionKind, ReleaseError, ReleaseIfExists, ReleasePlan, ReleaseView,
    ScheduleChange, plan_release,
};
pub use semantics::Semantics;
pub use transaction::{
    ArrayKeys, Delete, DeleteHistory, Document, DocumentWrite, IdGenerator, InvalidDocument,
    Mutation, MutationDecodeError, MutationDecodeErrorKind, MutationError, MutationErrorKind,
    MutationResult, NewDocument, NewId, Operation, RevisionMismatch, StoredDocument, TimeField,
    Touched, TxnContext, TxnError, TxnPlan, TxnSource, TxnView, decode_action_patch,
    decode_mutations, decode_patch_ops, plan_transaction,
};
pub use variant::{
    Conditions, VariantAction, VariantBundle, VariantDocumentAction, VariantDocumentCreate,
    VariantError, VariantPlanError, plan_variant,
};
