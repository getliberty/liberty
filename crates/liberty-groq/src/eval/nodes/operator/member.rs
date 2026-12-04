//! `left in <array>` and `references(<array>)` scan or probe the
//! array's [`MemberSet`] when the array is row-invariant. `x in *[…]._id`
//! over `N` rows and `M` ids is then `O(N + M)` instead of `O(N·M)`.
//!
//! **Which arrays.** Only a right operand the query fixes for many rows
//! is hashed ([`hashable`]): a constant (a literal or a bound parameter),
//! a shared subquery or an invariant cell. An array built per row (a
//! literal of row values, a document's field) is always scanned. A set is
//! built when the same site meets the array again and has enough credit.
//!
//! **Charging.** A scan visits every element (a step each) and reads the
//! bytes each comparison reads, as it runs (SEC-15, C2). Building a set
//! hashes [`MemberSet::cost`] bytes; it is paid from the credit the scans
//! at that site were charged (a step per element visited) and built only
//! when that credit covers it, as `eval::join` pays its indexes: a build
//! never costs more than the scans it replaces. A probe is charged one
//! visit and `min(|left|, longest element)` bytes, never more than the
//! scan (a hit reads at least `|left|` bytes of the equal element, a miss
//! at least `min(|left|, |longest|)` of the longest), and it hashes no
//! more than that ([`MemberSet::contains`]).
//!
//! **Memory.** A set takes [`MemberSet::ENTRY_BYTES`] per element from the
//! cache share of `eval::reuse` (`QueryLimits::memory.cache`)
//! (the array itself is already held by the query or the slot) and gives
//! them back when its site meets another array. A set that does not fit is
//! not built. That site scans.

use std::sync::Arc;

use super::Site;
pub(crate) use super::sets::Members;
use super::sets::{Use, build};
use crate::Error;
use crate::eval::Evaluator;
use crate::eval::charge::{UNITS_PER_STEP, compared_bytes, text_bytes};
use crate::ir::{Node, NodeKind};
use crate::semantics::{EqKey, Equality, MemberSet};
use crate::source::DocumentSource;
use crate::value::Value;

/// Arrays shorter than this are always scanned: a few comparisons cost
/// less than hashing the left side.
const HASHED_FROM: usize = 8;

/// The cache site for a row-invariant array operand. Per-row arrays scan.
pub(crate) fn hashable(right: &Node) -> Option<Site> {
    match right.kind {
        NodeKind::Const(Value::Array(_))
        | NodeKind::Param(_)
        | NodeKind::Shared { .. }
        | NodeKind::Invariant { .. } => Some(Site::of(right)),
        _ => None,
    }
}

/// A handle to one cached set for the duration of a membership check.
/// The evaluator stays available to charge probes and document traversal.
pub(crate) struct Probe {
    site: Site,
    address: usize,
    equality: Equality,
    longest: usize,
}

impl Probe {
    fn cached(members: &Members, site: Site, address: usize, equality: Equality) -> Option<Self> {
        let longest = members.built(site, address, equality)?.longest();
        Some(Self {
            site,
            address,
            equality,
            longest,
        })
    }

    /// Only nonempty string keys can match a truthy `_ref`.
    pub(crate) fn has_reference_ids(&self) -> bool {
        self.longest != 0
    }

    /// Match a borrowed reference without cloning its string handle.
    pub(crate) fn matches_reference<S: DocumentSource + ?Sized>(
        &self,
        ev: &mut Evaluator<'_, S>,
        id: &str,
    ) -> Result<bool, Error> {
        self.check(ev, id.len(), |set| set.contains_key(EqKey::String(id)))
    }

    pub(super) fn contains<S: DocumentSource + ?Sized>(
        &self,
        ev: &mut Evaluator<'_, S>,
        left: &Value,
    ) -> Result<bool, Error> {
        self.check(ev, text_bytes(left), |set| set.contains(left))
    }

    /// One visit and at most the length of the longest key in bytes.
    fn check<S: DocumentSource + ?Sized>(
        &self,
        ev: &mut Evaluator<'_, S>,
        bytes: usize,
        matches: impl FnOnce(&MemberSet) -> bool,
    ) -> Result<bool, Error> {
        ev.visit(1)?;
        ev.read(bytes.min(self.longest))?;
        Ok(ev
            .members()
            .built(self.site, self.address, self.equality)
            .is_some_and(matches))
    }
}

/// A shared list's set is usable without handing out or charging reuse of
/// the entire list (`eval::reuse`). Each probe pays for the entry it reads.
pub(crate) fn probe_shared<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    equality: Equality,
    right: &Node,
    site: Site,
) -> Option<Probe> {
    let NodeKind::Shared { slot, .. } = right.kind else {
        return None;
    };
    let Value::Array(items) = ev.slots().built(slot)? else {
        return None;
    };
    let address = Arc::as_ptr(items).addr();
    Probe::cached(ev.members(), site, address, equality)
}

/// A reusable membership test, if this array fits the cache policy.
/// Otherwise pay for scanning its elements now. This same visit lets
/// `references` check for any ids and funds a build even when the first
/// document already contains many references.
pub(crate) fn prepare<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    equality: Equality,
    items: &Arc<[Value]>,
    site: Option<Site>,
) -> Result<Option<Probe>, Error> {
    let site = site.filter(|_| items.len() >= HASHED_FROM);
    if let Some(site) = site {
        let address = Arc::as_ptr(items).addr();
        if let Some(probe) = Probe::cached(ev.members(), site, address, equality) {
            return Ok(Some(probe));
        }
        let mut released = 0;
        let cost = || MemberSet::cost(items, equality);
        let used = ev.members().meet(site, items, cost, &mut released);
        ev.slots().give_back(released);
        if used == Use::Build
            && build(ev, site, equality, items)
            && let Some(probe) = Probe::cached(ev.members(), site, address, equality)
        {
            return Ok(Some(probe));
        }
    }
    ev.visit(items.len())?;
    if let Some(site) = site {
        ev.members()
            .credit(site, (items.len() as u64).saturating_mul(UNITS_PER_STEP));
    }
    Ok(None)
}

/// `left in items` with `equality`, at the site of a row-invariant right
/// operand ([`hashable`]; `None`: always a scan).
pub(super) fn member<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    equality: Equality,
    left: &Value,
    items: &Arc<[Value]>,
    site: Option<Site>,
) -> Result<Value, Error> {
    if let Some(probe) = prepare(ev, equality, items, site)? {
        return probe.contains(ev, left).map(Value::Bool);
    }
    // The scan's visits are paid. Charge each comparison before it runs.
    for item in items.iter() {
        ev.read(compared_bytes(left, item))?;
        if equality.equal(left, item) {
            return Ok(Value::Bool(true));
        }
    }
    Ok(Value::Bool(false))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::json;

    use super::super::sets::{Remembered, set_bytes};
    use super::{Site, member};
    use crate::eval::{Budget, EvalContext, Evaluator, Scope};
    use crate::lower::bind;
    use crate::parse;
    use crate::semantics::Equality;
    use crate::source::MemorySource;
    use crate::value::{DateTime, Value};

    fn list(prefix: &str) -> Arc<[Value]> {
        (0..12)
            .map(|i| Value::from(format!("{prefix}{i}").as_str()))
            .collect()
    }

    /// What `site` remembers: `"seen"`, `"built"` or `"refused"`.
    fn state<S: crate::source::DocumentSource + ?Sized>(
        ev: &mut Evaluator<'_, S>,
        site: Site,
    ) -> &'static str {
        match ev.members().sites.get(&site) {
            Some(Remembered::Seen { .. }) => "seen",
            Some(Remembered::Built { .. }) => "built",
            Some(Remembered::Refused { .. }) => "refused",
            None => "none",
        }
    }

    /// Scan, then build (the scan's credit covers the hashing), then
    /// probe; another array gives the set's bytes back; every answer is
    /// the scan's.
    #[test]
    fn an_in_scans_builds_probes_and_gives_its_units_back() {
        let source = MemorySource::new(Vec::new());
        let cx = EvalContext::new(DateTime::EPOCH);
        let mut ev = Evaluator::new(&source, &cx);
        let start = ev.slots().left();
        let site = Site(4096);
        let (a, b) = (list("a"), list("b"));
        let ask = |ev: &mut Evaluator<'_, MemorySource>, left: &str, items: &Arc<[Value]>| {
            member(ev, Equality::Groq, &Value::from(left), items, Some(site))
                .unwrap_or_else(|e| panic!("{e}"))
        };
        assert_eq!(ask(&mut ev, "a3", &a), Value::Bool(true));
        assert_eq!(state(&mut ev, site), "seen");
        assert_eq!(ask(&mut ev, "zz", &a), Value::Bool(false));
        assert_eq!(state(&mut ev, site), "built");
        assert_eq!(ev.slots().left(), start - set_bytes(12));
        assert_eq!(ask(&mut ev, "a11", &a), Value::Bool(true));
        assert_eq!(ask(&mut ev, "b1", &a), Value::Bool(false));
        assert_eq!(ask(&mut ev, "b1", &b), Value::Bool(true));
        assert_eq!(state(&mut ev, site), "seen");
        assert_eq!(
            ev.slots().left(),
            start,
            "the replaced set's units are back"
        );
        assert_eq!(ask(&mut ev, "a1", &b), Value::Bool(false));
        assert_eq!(state(&mut ev, site), "built");
        let c: Arc<[Value]> = b.iter().cloned().collect();
        assert_eq!(ask(&mut ev, "b2", &c), Value::Bool(true));
        assert_eq!(
            state(&mut ev, site),
            "seen",
            "an equal array elsewhere is another array"
        );
        assert_eq!(ev.slots().left(), start);
    }

    /// A set that does not fit is refused: that array is scanned, with
    /// nothing reserved, and the right answers.
    #[test]
    fn a_set_over_the_allowance_is_refused_and_scanned() {
        let source = MemorySource::new(Vec::new());
        let mut cx = EvalContext::new(DateTime::EPOCH);
        cx.limits.memory.cache = set_bytes(12) - 1;
        let mut ev = Evaluator::new(&source, &cx);
        let site = Site(4096);
        let a = list("a");
        for (left, found) in [("a1", true), ("a2", true), ("x", false), ("a11", true)] {
            let answer = member(&mut ev, Equality::Groq, &Value::from(left), &a, Some(site));
            assert_eq!(answer.ok(), Some(Value::Bool(found)), "{left}");
        }
        assert_eq!(state(&mut ev, site), "refused");
        assert_eq!(ev.slots().left(), set_bytes(12) - 1);
    }

    /// Only row-invariant arrays get a set: the parameter list here, never
    /// the per-row `tags` or the per-row literal; answers are the scan's.
    #[test]
    fn only_row_invariant_arrays_are_hashed() {
        let documents: Vec<Value> = (0..100)
            .map(|i| {
                let tags: Vec<String> = (0..8 + i % 5)
                    .map(|t| format!("t{}", (t * i) % 7))
                    .collect();
                Value::from(json!({"_id": format!("d{i}"), "tags": tags}))
            })
            .collect();
        let expected = documents
            .iter()
            .filter(|doc| {
                let json = doc.to_json();
                let id = json["_id"]
                    .as_str()
                    .map_or(0, |id| id[1..].parse::<usize>().unwrap_or(0));
                id % 3 == 0
                    && json["tags"]
                        .as_array()
                        .is_some_and(|tags| tags.contains(&json!("t3")))
            })
            .count();
        let source = MemorySource::new(documents);
        let mut cx = EvalContext::new(DateTime::EPOCH);
        let ids: Vec<String> = (0..100).step_by(3).map(|i| format!("d{i}")).collect();
        cx.params.insert("ids".into(), json!(ids));
        let text = "count(*[_id in $ids && 't3' in tags && 'x' in [_id, _id, _id, _id, _id, _id, _id, _id]])";
        let query = parse(text).unwrap_or_else(|e| panic!("{e}"));
        let mut budget = Budget::new(cx.limits);
        let bound = bind(query.ir(), &cx, &mut budget).unwrap_or_else(|e| panic!("{e}"));
        let mut ev = Evaluator::with_params(&source, &cx, budget, &bound.params);
        let start = ev.slots().left();
        let count = ev.eval(&bound.ir.root, &Scope::root(&Value::Null));
        assert_eq!(
            count.ok(),
            Some(Value::from(0.0)),
            "'x' is in no row's literal"
        );
        let text = "count(*[_id in $ids && 't3' in tags])";
        let query = parse(text).unwrap_or_else(|e| panic!("{e}"));
        let bound2 =
            bind(query.ir(), &cx, &mut Budget::new(cx.limits)).unwrap_or_else(|e| panic!("{e}"));
        let count = ev.eval(&bound2.ir.root, &Scope::root(&Value::Null));
        assert_eq!(
            count.ok(),
            u32::try_from(expected)
                .ok()
                .map(|n| Value::from(f64::from(n)))
        );
        let built: Vec<_> = ev
            .members()
            .sites
            .values()
            .filter(|remembered| matches!(remembered, Remembered::Built { .. }))
            .collect();
        assert_eq!(built.len(), 2, "one set per query's $ids, none per row");
        assert_eq!(ev.slots().left(), start - 2 * set_bytes(ids.len()));
    }

    /// One set for the parameter, even with repeated ids. The other
    /// argument changes per document and must never retain a row's array.
    #[test]
    fn references_respects_the_set_allowance_and_row_scope() {
        let source = MemorySource::new(
            (0..12)
                .map(|i| {
                    let candidate = if i % 2 == 0 { "other" } else { "absent" };
                    Value::from(json!({
                        "_ref": if i % 3 == 0 { "hit" } else { "other" },
                        "ids": vec![candidate; 16],
                    }))
                })
                .collect(),
        );
        let query = parse("count(*[references($ids) || references(ids)])")
            .unwrap_or_else(|e| panic!("{e}"));
        let ids = vec!["hit"; 16];
        let bytes = set_bytes(ids.len());
        for (allowance, remaining) in [(bytes, 0), (bytes - 1, bytes - 1)] {
            let mut cx = EvalContext::new(DateTime::EPOCH);
            cx.limits.memory.cache = allowance;
            cx.params.insert("ids".into(), json!(ids));
            let mut budget = Budget::new(cx.limits);
            let bound = bind(query.ir(), &cx, &mut budget).unwrap_or_else(|e| panic!("{e}"));
            let mut ev = Evaluator::with_params(&source, &cx, budget, &bound.params);
            let count = ev
                .eval(&bound.ir.root, &Scope::root(&Value::Null))
                .unwrap_or_else(|e| panic!("{e}"));
            assert_eq!(count, Value::from(8.0));
            assert_eq!(ev.members().sites.len(), 1);
            assert_eq!(ev.slots().left(), remaining);
        }
    }

    /// A probe hashes no more than it is charged: a 1 MB text against
    /// short elements is answered by its length, and costs the steps of
    /// one visit, less than the scan's.
    #[test]
    fn a_long_text_probe_costs_no_more_than_the_scan() {
        let source = MemorySource::new(Vec::new());
        let cx = EvalContext::new(DateTime::EPOCH);
        let mut ev = Evaluator::new(&source, &cx);
        let site = Site(4096);
        let a = list("a");
        let long = Value::from("a".repeat(1 << 20).as_str());
        let before = ev.steps();
        let scanned = member(&mut ev, Equality::Groq, &long, &a, Some(site));
        let scan = ev.steps() - before;
        let built = member(&mut ev, Equality::Groq, &long, &a, Some(site));
        assert_eq!(state(&mut ev, site), "built");
        let before = ev.steps();
        let probed = member(&mut ev, Equality::Groq, &long, &a, Some(site));
        let probe = ev.steps() - before;
        assert_eq!(
            (scanned.ok(), built.ok()),
            (Some(Value::Bool(false)), Some(Value::Bool(false)))
        );
        assert_eq!(probed.ok(), Some(Value::Bool(false)));
        assert!(probe <= scan, "probe {probe} > scan {scan}");
    }
}
