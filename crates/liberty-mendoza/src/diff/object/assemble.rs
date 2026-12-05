//! The patch of one candidate for a target object: the candidate copied
//! (and pruned) or started blank, then every target field aliased, rebuilt
//! through its sub-request, or set.

use std::collections::HashSet;

use super::reconstruct::Candidate;
use crate::diff::differ::Differ;
use crate::diff::draft::Draft;
use crate::diff::request::Request;

impl<'a> Differ<'_, 'a> {
    pub(super) fn assemble_object(
        &self,
        candidate: &Candidate,
        fields: &[usize],
        target_keys: &HashSet<&str>,
        field_requests: &[Vec<Request<'a>>],
    ) -> (Vec<Draft<'a>>, usize) {
        let (mut patch, mut size, is_copy) = self.open_candidate(candidate, target_keys);
        for (position, &field) in fields.iter().enumerate() {
            let field_entry = self.right.entry(field);
            let Some(key) = field_entry.key else { continue };

            if let Some(alias) = candidate.alias[position] {
                if !alias.same_key {
                    patch.push(Draft::PushFieldCopy(alias.field));
                    patch.push(Draft::ReturnIntoObjectPop(key));
                    size += 3 + key.len();
                } else if !is_copy {
                    patch.push(Draft::ObjectCopyField(alias.field));
                    size += 2;
                }
                continue;
            }

            let sub = candidate.subs[position].and_then(|i| field_requests[position].get(i));
            if let Some(sub) = sub
                && let Some(sub_patch) = &sub.patch
            {
                patch.extend_from_slice(sub_patch);
                size += sub.size;
                if sub.output_key == Some(key) {
                    patch.push(Draft::ReturnIntoObjectSameKeyPop);
                    size += 1;
                } else {
                    patch.push(Draft::ReturnIntoObjectPop(key));
                    size += 1 + key.len();
                }
            } else {
                patch.push(Draft::ObjectSetFieldValue(field_entry.value, key));
                size += 1 + key.len() + field_entry.size;
            }
        }
        (patch, size)
    }

    /// The start of a candidate's patch: the candidate copied with the
    /// fields the target lacks deleted, or a blank object, whichever leaves
    /// fewer fields to touch. Its size, and whether it copied.
    fn open_candidate(
        &self,
        candidate: &Candidate,
        target_keys: &HashSet<&str>,
    ) -> (Vec<Draft<'a>>, usize, bool) {
        let object = candidate.object;
        let removed: Vec<usize> = self
            .left
            .children(object)
            .map(|child| self.left.entry(child))
            .filter(|child| !child.key.is_some_and(|k| target_keys.contains(k)))
            .map(|child| child.index)
            .collect();
        let aliased = candidate.alias.iter().flatten().count();
        // Copying pays off when fewer fields must be deleted than can be kept.
        let is_copy = removed.len() < aliased;

        let mut patch = Vec::new();
        let mut size = 2;
        if is_copy {
            self.enter_copy(&mut patch, object);
            for field in removed {
                patch.push(Draft::ObjectDeleteField(field));
                size += 2;
            }
        } else {
            self.enter_blank(&mut patch, object);
        }
        (patch, size, is_copy)
    }
}
