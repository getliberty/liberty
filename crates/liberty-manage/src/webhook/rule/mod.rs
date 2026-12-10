//! A webhook's rule: the operations it fires on, its GROQ filter and
//! projection (MGMT-R §2.9, `D:webhooks`). [`Rule::compile`] compiles both
//! in `Mode::Delta` (`before()`, `after()`, `delta::*`) and the GROQ
//! dialect of the hook's API version, through the process's compiled
//! queries (`QueryCache`, the one `/query` and listeners use) kept for the
//! hook's project: a text compiles once per project however many hooks,
//! versions of a hook or workers use it. [`Rule::evaluate`] then decides
//! any number of changes without parsing again. [`Rule::check`] compiles
//! the same way and keeps nothing: a write's validation, once per write,
//! whose result nothing reuses (a dry run or a refused write must not
//! leave entries for a hook that never was). [`Rule::compile`] compiles
//! under the query limits the delivery worker evaluates rules under (the
//! process's, as listeners'), with no deadline; the worker gives each
//! evaluation the deadline `WebhookLimits::rule_timeout`.
//!
//! Both read the changed document as `@` (`evaluate_at`, groq-js's
//! `root`): the document after the change, or before it for a delete
//! (unverified: settle with fixture `mgmt-hook-delete-scope`). Without a
//! projection the body is that document (`D:webhooks`: "the whole document
//! after the change").
//!
//! - `compiled`: [`Rule`] and [`RuleError`].
//! - `change`: what a rule is made of and decides ([`Operation`],
//!   [`RuleSpec`], [`Change`], [`Verdict`], [`Skip`]); which variants it
//!   fires on is `liberty_core::DocumentClasses`.

mod change;
mod compiled;

pub use self::change::{Change, Operation, RuleSpec, Skip, Verdict};
pub use self::compiled::{Rule, RuleError};
