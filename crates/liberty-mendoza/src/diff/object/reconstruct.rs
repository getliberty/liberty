//! Finding the candidates for a target object and the sub-requests of
//! their fields, then offering each candidate's patch (`assemble`).

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use crate::diff::differ::Differ;
use crate::diff::request::Request;
use crate::diff::tree::Digest;
use liberty_value::compare_utf16;

#[derive(Clone, Copy)]
pub(super) struct Alias {
    /// Sorted key index of the source field in the candidate.
    pub(super) field: usize,
    /// Whether the source field has the same key as the target field.
    pub(super) same_key: bool,
}

pub(super) struct Candidate {
    /// The left object this candidate starts from.
    pub(super) object: usize,
    /// Index of the request this candidate answers.
    request: usize,
    /// Per target field (by position): the equal candidate field, if any.
    pub(super) alias: Vec<Option<Alias>>,
    /// Per target field (by position): its sub-request, as an index into
    /// that field's request list. Candidates on the same object share them.
    pub(super) subs: Vec<Option<usize>>,
}

impl<'a> Differ<'_, 'a> {
    /// Complexity: O(C × (F + L)) work units, charged before recursing, for
    /// C candidates (per request: its primary plus at most 32 per lookup,
    /// one lookup per target field; see `objects_with_xor`),
    /// F target fields and L fields per candidate; each alias lookup is
    /// O(log L). Returns without offering anything once the budget is spent.
    pub(in crate::diff) fn reconstruct_object(&self, idx: usize, requests: &mut [Request<'a>]) {
        let target = self.right.entry(idx);
        let fields: Vec<usize> = self.right.children(idx).collect();
        let Some(mut candidates) = self.object_candidates(target.xor, &fields, requests) else {
            return;
        };
        let matching: usize = candidates
            .iter()
            .map(|c| fields.len() + self.left.entry(c.object).len())
            .sum();
        // Alias lookups, the merge below and assembling: three passes.
        if !self.charge(3 * matching) {
            return;
        }
        for candidate in &mut candidates {
            candidate.alias = fields
                .iter()
                .map(|&f| self.object_alias(candidate.object, f))
                .collect();
        }

        let mut field_requests = self.field_requests(&fields, &mut candidates);
        for (position, &field) in fields.iter().enumerate() {
            self.reconstruct(field, &mut field_requests[position]);
        }

        let target_keys: HashSet<&str> = fields
            .iter()
            .filter_map(|&f| self.right.entry(f).key)
            .collect();
        for candidate in &candidates {
            let (patch, size) =
                self.assemble_object(candidate, &fields, &target_keys, &field_requests);
            let key = self.left.entry(candidate.object).key;
            requests[candidate.request].offer(patch, size, key);
        }
    }

    /// One sub-request per candidate object and unaliased target field,
    /// against the candidate's field of the same key (a merge of two sorted
    /// key lists). Records each candidate's sub-request indices.
    fn field_requests(
        &self,
        fields: &[usize],
        candidates: &mut [Candidate],
    ) -> Vec<Vec<Request<'a>>> {
        let mut field_requests: Vec<Vec<Request<'a>>> = fields.iter().map(|_| Vec::new()).collect();
        let mut by_object: HashMap<usize, Vec<Option<usize>>> = HashMap::new();
        for candidate in candidates.iter_mut() {
            if let Some(subs) = by_object.get(&candidate.object) {
                candidate.subs.clone_from(subs);
                continue;
            }
            let mut subs = vec![None; fields.len()];
            let mut existing = self.left.children(candidate.object).peekable();
            for (position, &field) in fields.iter().enumerate() {
                let field_entry = self.right.entry(field);
                let Some(key) = field_entry.key else { continue };
                if candidate.alias[position].is_some() {
                    continue;
                }
                while let Some(&child) = existing.peek() {
                    let Some(child_key) = self.left.entry(child).key else {
                        break;
                    };
                    match compare_utf16(child_key, key) {
                        Ordering::Greater => break,
                        Ordering::Equal => {
                            subs[position] = Some(field_requests[position].len());
                            field_requests[position].push(Request::new(
                                Some(candidate.object),
                                child,
                                field_entry.size + 1,
                            ));
                            break;
                        }
                        Ordering::Less => {
                            existing.next();
                        }
                    }
                }
            }
            by_object.insert(candidate.object, subs.clone());
            candidate.subs = subs;
        }
        field_requests
    }

    /// The field of `object` equal to right field `field`: the one with the
    /// same key if there is one, else the lowest sorted index (as in Go).
    ///
    /// Complexity: O(log L) for L fields of `object` with that value (a
    /// binary search by key over them; they are in key order).
    fn object_alias(&self, object: usize, field: usize) -> Option<Alias> {
        let field_entry = self.right.entry(field);
        let sources = self
            .index
            .children_with_digest(object, field_entry.digest)?;
        let first = self.left.entry(sources.first()).index;
        let fallback = Alias {
            field: first,
            same_key: false,
        };
        let Some(key) = field_entry.key else {
            return Some(fallback);
        };
        let (mut low, mut high) = (0, sources.len());
        while low < high {
            let middle = low + (high - low) / 2;
            // `middle < sources.len()`, and every source is a field of an
            // object, so it has a key. Should either ever fail, fall back
            // to the lowest equal field explicitly: the alias stays correct
            // (the values are equal), it is only not the same-key one.
            let source_key = sources
                .get(middle)
                .map(|source| self.left.entry(source))
                .and_then(|source| source.key.map(|key| (source.index, key)));
            debug_assert!(source_key.is_some(), "alias source without a key");
            let Some((source_index, source_key)) = source_key else {
                return Some(fallback);
            };
            match compare_utf16(source_key, key) {
                Ordering::Less => low = middle + 1,
                Ordering::Greater => high = middle,
                Ordering::Equal => {
                    return Some(Alias {
                        field: source_index,
                        same_key: true,
                    });
                }
            }
        }
        Some(fallback)
    }

    /// The requests' primaries that are objects, then the left objects that
    /// are children of a request's context and differ from the target in one
    /// field (found through the XOR index; if there are many, only those
    /// nearest the primary). Duplicates are dropped. `None` once the work
    /// budget is spent.
    ///
    /// Complexity: O(R × F) lookups for R requests and F target fields, each
    /// yielding at most 32 objects.
    fn object_candidates(
        &self,
        target_xor: Digest,
        fields: &[usize],
        requests: &[Request<'a>],
    ) -> Option<Vec<Candidate>> {
        let mut candidates = Vec::with_capacity(requests.len());
        let mut seen = HashSet::new();
        let mut add = |object: usize, request: usize| {
            if seen.insert((object, request)) {
                candidates.push(Candidate {
                    object,
                    request,
                    alias: Vec::new(),
                    subs: Vec::new(),
                });
            }
        };
        for (i, request) in requests.iter().enumerate() {
            if self.left.entry(request.primary).is_non_empty_object() {
                add(request.primary, i);
            }
        }
        for &field in fields {
            let all_but_one = target_xor.xor(self.right.entry(field).digest);
            for (i, request) in requests.iter().enumerate() {
                if !self.charge(1) {
                    return None;
                }
                for other in
                    self.index
                        .objects_with_xor(request.context, all_but_one, request.primary)
                {
                    if !self.charge(1) {
                        return None;
                    }
                    if other != request.primary {
                        add(other, i);
                    }
                }
            }
        }
        Some(candidates)
    }
}
