//! The steps of [`State`] an upload's claim and a document's name add to
//! the GC protocol: collisions and digest mismatches (`claim_in` with the
//! blob's facts), and liveness through real asset documents.

use std::time::Duration;

use liberty_assets::{BlobClaim, BlobFacts};
use liberty_core::{ProjectId, Sha256Hex};
use liberty_store::StoreError;

use super::catalog_state::State;

impl State {
    /// `claim_in` of the store for an upload's blob: a row with another
    /// SHA-1 is a digest mismatch, a new row whose SHA-1 another blob has
    /// is a collision; otherwise [`Self::claim`].
    pub(crate) fn claim_blob(
        &mut self,
        project: &ProjectId,
        blob: &BlobFacts,
        deadline: Duration,
    ) -> Result<BlobClaim, StoreError> {
        match self.rows.get(&blob.sha256) {
            Some(row)
                if row
                    .facts
                    .as_ref()
                    .is_some_and(|facts| facts.sha1 != blob.sha1) =>
            {
                return Err(StoreError::BlobDigestMismatch {
                    sha256: blob.sha256,
                });
            }
            Some(_) => {}
            None => {
                let colliding = self
                    .rows
                    .values()
                    .filter_map(|row| row.facts.as_ref())
                    .find(|facts| facts.sha1 == blob.sha1);
                if let Some(facts) = colliding {
                    return Ok(BlobClaim::Collision {
                        existing_sha256: facts.sha256,
                    });
                }
            }
        }
        Ok(self.claim(project, blob.sha256, Some(blob), deadline))
    }

    /// Whether an asset document of `project` names blob `sha256`.
    pub(crate) fn referenced(&self, project: &ProjectId, sha256: &Sha256Hex) -> bool {
        let key = (project.clone(), *sha256);
        self.documents.contains(&key)
            || self
                .rows
                .get(sha256)
                .and_then(|row| row.facts.as_ref())
                .is_some_and(|facts| {
                    self.named
                        .contains(&(project.clone(), facts.sha1.to_string()))
                })
    }
}
