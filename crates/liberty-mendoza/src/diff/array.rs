//! Reconstructing a non-empty array.
//!
//! The only candidates are the requests' primaries that are arrays. Target
//! elements equal to a candidate element become slices of the candidate (runs
//! of adjacent elements share one `ArrayAppendSlice`); the rest are rebuilt
//! against the candidate element at the same position, or written out.

use std::collections::HashMap;

use super::differ::Differ;
use super::draft::Draft;
use super::request::Request;

#[derive(Clone, Copy)]
struct Alias {
    /// Left entry of the equal element.
    child: usize,
    /// Index of the equal element in the candidate.
    element: usize,
    next_is_adjacent: bool,
}

struct Candidate {
    /// The left array this candidate starts from.
    array: usize,
    /// Index of the request this candidate answers.
    request: usize,
    /// Per target position: the equal candidate element, if any.
    alias: Vec<Option<Alias>>,
    /// Per target position: its sub-request, as an index into that
    /// position's request list. Candidates on the same array share them.
    subs: Vec<Option<usize>>,
}

impl<'a> Differ<'_, 'a> {
    /// Complexity: O(C × E) work units, charged before recursing, for C
    /// candidates (one per request) and E target elements; each alias lookup
    /// is O(1). Returns without offering anything once the budget is spent.
    pub(super) fn reconstruct_array(&self, idx: usize, requests: &mut [Request<'a>]) {
        let elements: Vec<usize> = self.right.children(idx).collect();
        let mut candidates: Vec<Candidate> = requests
            .iter()
            .enumerate()
            .filter(|(_, request)| self.left.entry(request.primary).is_non_empty_array())
            .map(|(i, request)| Candidate {
                array: request.primary,
                request: i,
                alias: Vec::with_capacity(elements.len()),
                subs: Vec::new(),
            })
            .collect();

        // Alias lookups, sub-requests and assembling: three passes.
        if !self.charge(3 * candidates.len() * (1 + elements.len())) {
            return;
        }
        for candidate in &mut candidates {
            for &element in &elements {
                let alias = self.array_alias(candidate, element);
                candidate.alias.push(alias);
            }
        }

        let mut element_requests = self.element_requests(&elements, &mut candidates);

        for (position, &element) in elements.iter().enumerate() {
            self.reconstruct(element, &mut element_requests[position]);
        }

        for candidate in &candidates {
            let (patch, size) = self.assemble_array(candidate, &elements, &element_requests);
            let key = self.left.entry(candidate.array).key;
            requests[candidate.request].offer(patch, size, key);
        }
    }

    /// One sub-request per candidate array and unaliased target element,
    /// against the candidate's element at the same position. Records each
    /// candidate's sub-request indices.
    fn element_requests(
        &self,
        elements: &[usize],
        candidates: &mut [Candidate],
    ) -> Vec<Vec<Request<'a>>> {
        let mut element_requests: Vec<Vec<Request<'a>>> =
            elements.iter().map(|_| Vec::new()).collect();
        let mut by_array: HashMap<usize, Vec<Option<usize>>> = HashMap::new();
        for candidate in candidates.iter_mut() {
            if let Some(subs) = by_array.get(&candidate.array) {
                candidate.subs.clone_from(subs);
                continue;
            }
            let mut subs = vec![None; elements.len()];
            let existing = self.left.children(candidate.array);
            for ((position, &element), child) in elements.iter().enumerate().zip(existing) {
                if candidate.alias[position].is_none() {
                    let size = self.right.entry(element).size + 1;
                    subs[position] = Some(element_requests[position].len());
                    element_requests[position].push(Request::new(
                        Some(candidate.array),
                        child,
                        size,
                    ));
                }
            }
            by_array.insert(candidate.array, subs.clone());
            candidate.subs = subs;
        }
        element_requests
    }

    /// The candidate element equal to right element `element`, chosen as Go
    /// does: the one right after the previous alias (extending a run of
    /// adjacent elements) if it is equal, else the lowest equal one. Must be
    /// called in target order; marks the previous alias as continued.
    fn array_alias(&self, candidate: &mut Candidate, element: usize) -> Option<Alias> {
        let digest = self.right.entry(element).digest;
        let first = self
            .index
            .children_with_digest(candidate.array, digest)?
            .first();
        if let Some(Some(previous)) = candidate.alias.last_mut()
            && let Some(next) = self.left.next_sibling(previous.child)
            && self.left.entry(next).digest == digest
        {
            previous.next_is_adjacent = true;
            return Some(Alias {
                child: next,
                element: previous.element + 1,
                next_is_adjacent: false,
            });
        }
        Some(Alias {
            child: first,
            element: self.left.entry(first).index,
            next_is_adjacent: false,
        })
    }

    fn assemble_array(
        &self,
        candidate: &Candidate,
        elements: &[usize],
        element_requests: &[Vec<Request<'a>>],
    ) -> (Vec<Draft<'a>>, usize) {
        let array = candidate.array;
        let mut patch = Vec::new();
        let mut size = 2;
        self.enter_blank(&mut patch, array);

        let mut run_start = None;
        for (position, &element) in elements.iter().enumerate() {
            if let Some(alias) = candidate.alias[position] {
                let start = *run_start.get_or_insert(alias.element);
                if !alias.next_is_adjacent {
                    patch.push(Draft::ArrayAppendSlice(start, alias.element + 1));
                    size += 3;
                    run_start = None;
                }
                continue;
            }

            let sub = candidate.subs[position].and_then(|i| element_requests[position].get(i));
            if let Some(sub) = sub
                && let Some(sub_patch) = &sub.patch
            {
                patch.extend_from_slice(sub_patch);
                patch.push(Draft::ReturnIntoArrayPop);
                size += sub.size + 1;
            } else {
                let element_entry = self.right.entry(element);
                patch.push(Draft::ArrayAppendValue(element_entry.value));
                size += 1 + element_entry.size;
            }
        }
        (patch, size)
    }
}
