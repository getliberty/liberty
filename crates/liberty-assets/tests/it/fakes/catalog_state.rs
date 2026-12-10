//! The fake catalog's state ([`State`]) and the steps that run under its
//! lock, each mirroring one locked statement group of the store
//! (`liberty-store/src/assets/{claim,gc,gc_release}.rs`), and the asset
//! documents whose names keep blobs alive.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use liberty_assets::{AssetDocument, BlobClaim, BlobFacts, BlobGcVerdict, GcClaim, GcScan};
use liberty_core::{DatasetScope, GcGrace, ProjectId, Sha256Hex};

/// Asset documents by dataset and `_id`.
pub(crate) type Documents = HashMap<DatasetScope, HashMap<String, AssetDocument>>;

/// A deletion mark: the clock when it was set, and a serial so that two
/// marks at the same instant differ (the store's `deleting_since` is
/// microsecond-precise).
pub(crate) type Mark = (Duration, u64);

/// The store's keyset scan position: `(last_claimed, project, sha256)`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct FakeCursor(Duration, ProjectId, [u8; 32]);

impl FakeCursor {
    /// The blob of the claim the scan stopped at.
    pub(crate) fn sha256(&self) -> Sha256Hex {
        Sha256Hex::from_bytes(self.2)
    }
}

/// A blob row: its facts (when an upload claimed it with them), whether
/// its bytes are stored (`stored_at`), its deletion mark (`deleting_since`).
pub(crate) struct Row {
    pub(crate) facts: Option<BlobFacts>,
    pub(crate) stored: bool,
    pub(crate) deleting: Option<Mark>,
}

/// Runs under the lock at a fixed point of a release (another node's
/// work at that moment).
pub(crate) type Hook = Box<dyn FnMut(&mut State, &Sha256Hex) + Send>;

/// Everything the catalog holds.
#[derive(Default)]
pub(crate) struct State {
    pub(crate) now: Duration,
    pub(crate) rows: HashMap<Sha256Hex, Row>,
    pub(crate) claims: HashMap<(ProjectId, Sha256Hex), Duration>,
    /// `(project, blob)` pairs some asset document in some dataset of the
    /// project names (set directly by GC tests).
    pub(crate) documents: HashSet<(ProjectId, Sha256Hex)>,
    /// `(project, SHA-1 hex)` of every asset document created through
    /// `FakeDocuments`: the id's second `-` part, as the store's liveness
    /// index reads it.
    pub(crate) named: HashSet<(ProjectId, String)>,
    /// The asset documents created through `FakeDocuments`.
    pub(crate) asset_documents: Documents,
    marks: u64,
    /// Runs before a release re-checks (between the scan and the release).
    pub(crate) before_release: Option<Hook>,
    /// Runs after the mark, before the objects are deleted.
    pub(crate) after_mark: Option<Hook>,
    /// The next release of this blob fails with a store error.
    pub(crate) fail_release_of: Option<Sha256Hex>,
    /// The `after` position of every scan, in order.
    pub(crate) scans: Vec<Option<FakeCursor>>,
}

impl State {
    /// `claim_in` of the store: a marked row answers `Deleting` until the
    /// mark is abandoned (older than twice `deadline`), then is taken over;
    /// a new row is unstored; the claim time is (re)set.
    pub(crate) fn claim(
        &mut self,
        project: &ProjectId,
        sha256: Sha256Hex,
        facts: Option<&BlobFacts>,
        deadline: Duration,
    ) -> BlobClaim {
        let now = self.now;
        let row = self.rows.entry(sha256).or_insert_with(|| Row {
            facts: facts.cloned(),
            stored: false,
            deleting: None,
        });
        let stored = match row.deleting {
            Some((at, _)) if now.saturating_sub(at) <= deadline * 2 => return BlobClaim::Deleting,
            // Abandoned: take the row over (its bytes no longer count).
            Some(_) => {
                row.deleting = None;
                false
            }
            None => row.stored,
        };
        self.claims.insert((project.clone(), sha256), now);
        if stored {
            BlobClaim::Existing
        } else {
            BlobClaim::New
        }
    }

    /// `mark_stored` of the store: only an unmarked row `project` claims.
    pub(crate) fn mark_stored(&mut self, project: &ProjectId, sha256: &Sha256Hex) -> bool {
        let claimed = self.claims.contains_key(&(project.clone(), *sha256));
        match self.rows.get_mut(sha256) {
            Some(row) if claimed && row.deleting.is_none() => {
                row.stored = true;
                true
            }
            _ => false,
        }
    }

    /// An asset document of `project` names `sha256` from now on.
    pub(crate) fn add_document(&mut self, project: &ProjectId, sha256: Sha256Hex) {
        self.documents.insert((project.clone(), sha256));
    }

    /// `project` no longer claims `sha256`.
    pub(crate) fn drop_claim(&mut self, project: &ProjectId, sha256: Sha256Hex) {
        self.claims.remove(&(project.clone(), sha256));
    }

    pub(crate) fn older_than(&self, at: Duration, age: Duration) -> bool {
        self.now.saturating_sub(at) > age
    }

    /// `gc_candidates.sql`: up to `limit` claims older than `grace` after
    /// `after`, in keyset order; referenced ones are renewed.
    pub(crate) fn scan(
        &mut self,
        grace: GcGrace,
        after: Option<&FakeCursor>,
        limit: u32,
    ) -> GcScan<FakeCursor> {
        self.scans.push(after.cloned());
        let mut old: Vec<FakeCursor> = self
            .claims
            .iter()
            .filter(|(_, at)| self.older_than(**at, grace.get()))
            .map(|((project, sha256), at)| FakeCursor(*at, project.clone(), *sha256.as_bytes()))
            .filter(|cursor| after.is_none_or(|after| cursor > after))
            .collect();
        old.sort();
        old.truncate(limit as usize);
        let mut unreferenced = Vec::new();
        for FakeCursor(_, project, sha256) in &old {
            let key = (project.clone(), Sha256Hex::from_bytes(*sha256));
            if self.referenced(&key.0, &key.1) {
                self.claims.insert(key, self.now);
            } else {
                unreferenced.push(GcClaim {
                    project: key.0,
                    sha256: key.1,
                });
            }
        }
        let scanned = u32::try_from(old.len()).expect("at most `limit` claims");
        let next = (scanned >= limit).then(|| old.pop()).flatten();
        GcScan {
            unreferenced,
            scanned,
            next,
        }
    }

    /// Step 1 of a release: re-check, release the claim and mark the blob
    /// when no claim remains; `Err` says why it was kept.
    pub(crate) fn release(
        &mut self,
        claim: &GcClaim,
        grace: GcGrace,
    ) -> Result<Option<Mark>, BlobGcVerdict> {
        self.run_hook(|state| &mut state.before_release, &claim.sha256);
        let key = (claim.project.clone(), claim.sha256);
        let Some(&at) = self.claims.get(&key) else {
            return Err(BlobGcVerdict::Missing);
        };
        if !self.older_than(at, grace.get()) {
            return Err(BlobGcVerdict::RecentlyClaimed);
        }
        if self.referenced(&key.0, &key.1) {
            return Err(BlobGcVerdict::Referenced);
        }
        self.claims.remove(&key);
        if self
            .claims
            .keys()
            .any(|(_, sha256)| *sha256 == claim.sha256)
        {
            return Err(BlobGcVerdict::Released);
        }
        Ok(self.mark(&claim.sha256))
    }

    /// `gc_abandoned`: marks older than twice `deadline`, oldest first.
    pub(crate) fn abandoned(&self, deadline: Duration, limit: u32) -> Vec<Sha256Hex> {
        let mut marked: Vec<(Mark, Sha256Hex)> = self
            .rows
            .iter()
            .filter_map(|(sha256, row)| row.deleting.map(|mark| (mark, *sha256)))
            .filter(|((at, _), _)| self.older_than(*at, deadline * 2))
            .collect();
        marked.sort_by_key(|(mark, _)| *mark);
        marked
            .into_iter()
            .take(limit as usize)
            .map(|(_, sha256)| sha256)
            .collect()
    }

    /// Re-marks an abandoned deletion (marked over twice `deadline` ago).
    pub(crate) fn resume(&mut self, sha256: &Sha256Hex, deadline: Duration) -> Option<Mark> {
        let (at, _) = self.rows.get(sha256)?.deleting?;
        if self.older_than(at, deadline * 2) {
            self.mark(sha256)
        } else {
            None
        }
    }

    /// Runs the after-mark hook (outside the release's locked step, as
    /// another transaction would).
    pub(crate) fn after_mark(&mut self, sha256: &Sha256Hex) {
        self.run_hook(|state| &mut state.after_mark, sha256);
    }

    /// Step 3: deletes the row if it still carries `mark`.
    pub(crate) fn delete_row(&mut self, sha256: &Sha256Hex, mark: Mark) -> BlobGcVerdict {
        let ours = self
            .rows
            .get(sha256)
            .is_some_and(|row| row.deleting == Some(mark));
        if ours {
            self.rows.remove(sha256);
            BlobGcVerdict::Deleted
        } else {
            BlobGcVerdict::Missing
        }
    }

    /// Runs the hook `pick` selects, taken out while it runs so it may use
    /// the state.
    fn run_hook(&mut self, pick: fn(&mut Self) -> &mut Option<Hook>, sha256: &Sha256Hex) {
        if let Some(mut hook) = pick(self).take() {
            hook(self, sha256);
            *pick(self) = Some(hook);
        }
    }

    /// Marks the row deleting (its bytes no longer count as stored).
    fn mark(&mut self, sha256: &Sha256Hex) -> Option<Mark> {
        self.marks += 1;
        let mark = (self.now, self.marks);
        let row = self.rows.get_mut(sha256)?;
        row.stored = false;
        row.deleting = Some(mark);
        Some(mark)
    }
}
