//! How a commit runs, as the request asked.
//!
//! The store sees one switch, `dryRun`. The request's other switches have
//! their homes where they act: `autoGenerateArrayKeys` and
//! `skipCrossDatasetReferenceValidation` in planning (`liberty-mutate`),
//! `returnDocuments` in shaping the response (`liberty-api`).

/// Whether a commit writes (W1 review L5: an enum, not a bool).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CommitMode {
    /// Plan, validate and write.
    #[default]
    Commit,
    /// Plan and validate, then roll back (`dryRun`).
    DryRun,
}
