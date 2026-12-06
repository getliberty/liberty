//! Which answers schedule the sequencer ([`Landing`]): a commit that landed
//! or may have, never one that was refused or must plan again.

use crate::write::commit::writer::{Landing, Next};
use crate::write::{CommitError, CommitOutcome};

#[test]
fn a_write_step_lands_when_committed_or_unknown() {
    let landed = |answer: Result<Next, CommitError>| answer.landed();
    assert!(landed(Ok(Next::Committed)));
    assert!(landed(Err(CommitError::OutcomeUnknown)));
    assert!(!landed(Ok(Next::Replan)));
    assert!(!landed(Err(CommitError::Conflict)));
    assert!(!landed(Err(CommitError::TransactionExists)));
}

#[test]
fn a_refused_commit_does_not_land() {
    let landed = |answer: Result<CommitOutcome, CommitError>| answer.landed();
    assert!(landed(Err(CommitError::OutcomeUnknown)));
    assert!(!landed(Err(CommitError::Conflict)));
    assert!(!landed(Err(CommitError::TransactionExists)));
    assert!(!landed(Err(CommitError::SequencingHalted)));
}
