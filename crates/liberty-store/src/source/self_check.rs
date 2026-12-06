//! The runtime check of pushed rows against `Constraint::matches` and the
//! total order (task R2).
//!
//! Whatever a pushed plan claims, the evaluator trusts: a filtered scan is
//! not filtered again, an ordered one not sorted, a sliced one not sliced.
//! A planner bug would silently change results, so the source checks the
//! claims on the rows themselves:
//!
//! - a sliced page ([`check`]) before handing it out, so a violation can
//!   still re-run the scan unpushed;
//! - a streamed scan ([`StreamCheck`]) row by row as the evaluator reads,
//!   where a violation can only fail the scan (rows were handed out).
//!
//! Cost: `O(c)` per document for `c` constraint nodes when the filter is
//! claimed (the filtering the evaluator skips), one `total_compare` per
//! order key when the order is.

use std::cmp::Ordering;

use liberty_groq::{ScanRequest, Value, total_compare};

use crate::error::PlanViolation as Violation;
use crate::pushdown::{Coverage, is_descending};

/// Checks a sliced `page` against `request` (which has a slice).
pub(crate) fn check(request: &ScanRequest, page: &[Value]) -> Result<(), Violation> {
    let slice_len = request
        .slice
        .map_or(usize::MAX, |slice| slice.end.saturating_sub(slice.start));
    if page.len() > slice_len {
        return Err(Violation::TooLong {
            len: page.len(),
            slice_len,
        });
    }
    if let Some(position) = page
        .iter()
        .position(|doc| !request.constraints.iter().all(|c| c.matches(doc)))
    {
        return Err(Violation::Unmatched(position));
    }
    match page
        .windows(2)
        .position(|pair| order(request, &pair[0], &pair[1]) != Ordering::Less)
    {
        Some(position) => Err(Violation::Unsorted(position + 1)),
        None => Ok(()),
    }
}

/// Checks a streamed scan's claims (its [`Coverage`]) one document at a
/// time.
#[derive(Debug)]
pub(crate) struct StreamCheck {
    request: ScanRequest,
    coverage: Coverage,
    previous: Option<Value>,
    position: usize,
}

impl StreamCheck {
    pub(crate) fn new(request: ScanRequest, coverage: Coverage) -> Self {
        Self {
            request,
            coverage,
            previous: None,
            position: 0,
        }
    }

    /// Checks the next document of the scan.
    pub(crate) fn next(&mut self, doc: &Value) -> Result<(), Violation> {
        let position = self.position;
        self.position += 1;
        if self.coverage.filtered() && !self.request.constraints.iter().all(|c| c.matches(doc)) {
            return Err(Violation::Unmatched(position));
        }
        if self.coverage.ordered() {
            if let Some(previous) = &self.previous
                && order(&self.request, previous, doc) != Ordering::Less
            {
                return Err(Violation::Unsorted(position));
            }
            // A cheap clone: values share their contents.
            self.previous = Some(doc.clone());
        }
        Ok(())
    }
}

/// The requested order of two presented documents: the order keys by
/// `total_compare` (reversed when descending), then `_id`. Distinct
/// documents never compare equal (presented ids are unique).
fn order(request: &ScanRequest, a: &Value, b: &Value) -> Ordering {
    // A missing attribute is GROQ null.
    const NULL: &Value = &Value::Null;
    request
        .order
        .iter()
        .map(|key| {
            let ordering = total_compare(
                key.path.get(a).unwrap_or(NULL),
                key.path.get(b).unwrap_or(NULL),
            );
            if is_descending(key) {
                ordering.reverse()
            } else {
                ordering
            }
        })
        .find(|ordering| *ordering != Ordering::Equal)
        .unwrap_or_else(|| id(a).cmp(&id(b)))
}

fn id(doc: &Value) -> Option<&str> {
    doc.as_object()
        .and_then(|object| object.get("_id"))
        .and_then(Value::as_str)
}

#[cfg(test)]
mod tests {
    use liberty_groq::{AttrPath, Direction, Key, OrderKey, ScanRequest, Slice, Value};
    use serde_json::json;

    use super::{Violation, check};

    fn docs(values: &[(&str, i64)]) -> Vec<Value> {
        values
            .iter()
            .map(|(id, n)| Value::from(json!({"_id": id, "n": n})))
            .collect()
    }

    #[test]
    fn checks_length_and_order() {
        let request = ScanRequest {
            order: vec![OrderKey {
                path: AttrPath::new(vec![Key::from("n")]),
                direction: Direction::Desc,
            }],
            slice: Some(Slice { start: 0, end: 2 }),
            ..ScanRequest::default()
        };
        assert_eq!(check(&request, &docs(&[("a", 2), ("b", 2)])), Ok(()));
        assert_eq!(
            check(&request, &docs(&[("b", 2), ("a", 2)])),
            Err(Violation::Unsorted(1))
        );
        assert_eq!(
            check(&request, &docs(&[("a", 1), ("b", 2), ("c", 3)])),
            Err(Violation::TooLong {
                len: 3,
                slice_len: 2
            })
        );
    }
}
