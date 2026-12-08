//! What the history clients send: a seeded generator and the operation
//! kinds of each workload.

use liberty_mutate::{Action, DeleteHistory, VersionAction, VersionCreate};

use crate::commit::actions::flow::{edit, id, publish, unpublish};

/// A small deterministic generator (splitmix64): the workload is a
/// function of the seed alone.
pub(super) struct Seeded(pub(super) u64);

impl Seeded {
    pub(super) fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        usize::try_from((z ^ (z >> 31)) % n as u64).unwrap()
    }

    pub(super) fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
        items[self.below(items.len())]
    }
}

pub(super) const SEED: u64 = 0x5EED_0009;
pub(super) const BASES: [&str; 2] = ["a", "b"];
pub(super) const IDS: [&str; 4] = ["a", "drafts.a", "b", "drafts.b"];

/// What a client may send.
#[derive(Debug, Clone, Copy)]
pub(super) enum Workload {
    /// Patches with and without `ifRevisionID`, replaces, deletes, and
    /// every document and version action ([`action`]).
    Mixed,
    /// Patches with and without `ifRevisionID` only: no document is
    /// created or deleted.
    Patches,
}

impl Workload {
    /// How many operation kinds it draws from: the mutations of the
    /// client's `match` (0-4), then [`action`]'s kinds (5-11).
    pub(super) fn kinds(self) -> usize {
        match self {
            Self::Mixed => 12,
            Self::Patches => 3,
        }
    }
}

/// Action kind `kind` (5-11) on family `base`; its version is
/// `versions.r1.<base>`.
pub(super) fn action(kind: usize, base: &str) -> Action {
    let (draft, version) = (format!("drafts.{base}"), format!("versions.r1.{base}"));
    match kind {
        5 => publish(base, None),
        6 => unpublish(base),
        7 => Action::Discard {
            target: id(&draft),
            history: DeleteHistory::Keep,
            if_revision: None,
        },
        8 => Action::Delete {
            published: id(base),
            include_drafts: vec![id(&draft), id(&version)],
            history: DeleteHistory::Keep,
        },
        9 => Action::Version(VersionAction::Create(VersionCreate::Copy {
            published: id(base),
            base: id(base),
            version: id(&version),
            if_base_revision: None,
        })),
        10 => Action::Version(VersionAction::Discard {
            version: id(&version),
            history: DeleteHistory::Keep,
            if_revision: None,
        }),
        _ => edit(base, r#"{"inc":{"n":1}}"#),
    }
}
