//! [`DatasetCore`]: one dataset's subscribers and its tail position,
//! without I/O (W5 brief §2.1). The actor feeds it commands and decoded
//! transactions one at a time, so a subscriber registered between two
//! transactions receives exactly the later ones.
//!
//! Per transaction: candidates come from the index (O(1) per id and type,
//! plus the wildcard groups); each candidate filter group is tested once
//! per document, however many subscribers share it; each subscriber gets
//! one queue slot per matched transaction (`try_send`, never waiting). A
//! subscriber out of queue room or bytes is cut off.

use std::collections::HashMap;
use std::sync::Arc;

use liberty_store::Seq;

use crate::core::delivery::DeliveryBatch;
use crate::core::index::Index;
use crate::core::matching::{Match, needs_bodies, transition_of};
use crate::core::slots::{Key, Slots};
use crate::core::subscriber::Subscriber;
use crate::error::{End, FilterFailure, HaltReason};
use crate::event::decoded::DecodedTxn;
use crate::filter::ListenFilter;
use crate::spec::Visible;

type Subscribers = Slots<(Subscriber, Key)>;

/// Subscribers sharing one filter and visibility.
#[derive(Debug)]
struct Group {
    filter: Arc<ListenFilter>,
    visible: Visible,
    /// Registration order decides who gets the last node byte permit.
    /// Removed keys never resolve again, even after their slot is reused.
    members: Vec<Key>,
    vacancies: usize,
    /// Members whose events carry a body.
    bodies_wanted: usize,
    /// The pass and document last tested, and its slot in the pass.
    pass: u64,
    slot: usize,
    last_doc: Option<usize>,
}

impl Group {
    fn live_count(&self) -> usize {
        self.members.len() - self.vacancies
    }

    /// Called once per successful removal from `subs`. Stable compaction
    /// visits at most two entries per vacancy since the previous pass,
    /// so member removal costs O(1) amortized and needs no backpointer.
    fn member_left(&mut self, subs: &Subscribers) {
        self.vacancies += 1;
        if self.vacancies >= self.live_count() {
            self.members.retain(|key| subs.get(*key).is_some());
            self.vacancies = 0;
        }
    }

    /// One slot lookup per entry, fewer than two entries per live member.
    fn live_members<'a>(
        &'a self,
        subs: &'a Subscribers,
    ) -> impl Iterator<Item = (Key, &'a Subscriber)> {
        self.members
            .iter()
            .filter_map(|&key| subs.get(key).map(|(subscriber, _)| (key, subscriber)))
    }
}

/// A filter group's events of one transaction.
type Hits = (Key, Vec<Match>);

/// One dataset's subscribers and tail position.
#[derive(Debug)]
pub(crate) struct DatasetCore {
    cursor: Seq,
    groups: Slots<Group>,
    /// Filter groups keyed in O(1) by `(filter key, Visible)` (now that
    /// `ReadGrant` implements `Hash + Eq`).
    group_of: HashMap<(Arc<str>, Visible), Key>,
    subs: Subscribers,
    index: Index,
    pass: u64,
}

impl DatasetCore {
    pub(crate) fn new(cursor: Seq) -> Self {
        Self {
            cursor,
            groups: Slots::default(),
            group_of: HashMap::new(),
            subs: Slots::default(),
            index: Index::default(),
            pass: 0,
        }
    }

    /// The last transaction delivered.
    pub(crate) fn cursor(&self) -> Seq {
        self.cursor
    }

    /// Moves an idle core to `head`: with no subscriber it delivered
    /// nothing, so nothing before `head` is owed. A busy core or an older
    /// `head` is left as it is (only the log moves the cursor then).
    pub(crate) fn skip_to(&mut self, head: Seq) {
        if self.is_idle() && head > self.cursor {
            self.cursor = head;
        }
    }

    pub(crate) fn is_idle(&self) -> bool {
        self.subs.is_empty()
    }

    /// Registers `sub`: it receives every transaction after the returned
    /// position.
    pub(crate) fn subscribe(&mut self, sub: Subscriber) -> (Key, Seq) {
        let spec = &sub.spec;
        let group_key = (Arc::clone(spec.filter.key()), spec.visible.clone());
        let group = if let Some(&group) = self.group_of.get(&group_key) {
            group
        } else {
            let group = self.groups.insert(Group {
                filter: Arc::clone(&spec.filter),
                visible: spec.visible.clone(),
                members: Vec::new(),
                vacancies: 0,
                bodies_wanted: 0,
                pass: 0,
                slot: 0,
                last_doc: None,
            });
            self.index.insert(&spec.filter, group);
            self.group_of.insert(group_key, group);
            group
        };
        let wants_bodies = spec.shape.needs_bodies();
        let key = self.subs.insert((sub, group));
        if let Some(group) = self.groups.get_mut(group) {
            group.members.push(key);
            group.bodies_wanted += usize::from(wants_bodies);
        }
        (key, self.cursor)
    }

    /// Removes subscriber `key` (a stale key is ignored: it was cut off).
    pub(crate) fn unsubscribe(&mut self, key: Key) -> Option<Subscriber> {
        let (sub, group_key) = self.subs.remove(key)?;
        let empty = self.groups.get_mut(group_key).is_some_and(|group| {
            group.member_left(&self.subs);
            group.bodies_wanted -= usize::from(sub.spec.shape.needs_bodies());
            group.members.is_empty()
        });
        if empty && let Some(group) = self.groups.remove(group_key) {
            self.index.remove(&group.filter, group_key);
            self.group_of
                .remove(&(Arc::clone(group.filter.key()), group.visible));
        }
        Some(sub)
    }

    /// Which changed ids require bodies to match or render an event.
    /// Type groups need both sides to identify candidates. Check wildcard
    /// groups once per transaction, then only the groups indexed by each id.
    /// O(wildcards + documents + matching index entries), no scratch space.
    pub(crate) fn body_filter(&self) -> impl Fn(&str) -> bool + '_ {
        let requires = |key: &Key| {
            self.groups.get(*key).is_some_and(|group| {
                group.bodies_wanted > 0 || needs_bodies(&group.filter, &group.visible)
            })
        };
        let all = self.index.has_types() || self.index.wildcard().iter().any(requires);
        move |id| all || self.index.by_id(id).iter().any(requires)
    }

    /// Queues `txn` for every subscriber it concerns and advances the
    /// cursor. Returns the subscribers it was queued for.
    pub(crate) fn deliver(&mut self, txn: &Arc<DecodedTxn>) -> usize {
        let (hits, failed) = self.test(txn);
        for (group, error) in failed {
            self.end_group(group, &End::Filter(error));
        }
        let mut queued = 0;
        let mut ended = Vec::new();
        for (group, matches) in hits {
            if matches.is_empty() {
                continue;
            }
            let Some(group) = self.groups.get(group) else {
                continue;
            };
            let mut batch = DeliveryBatch::new(txn, matches.into(), 0);
            for (member, sub) in group.live_members(&self.subs) {
                match sub.queue(&mut batch) {
                    Ok(()) => queued += 1,
                    Err(end) => ended.push((member, end)),
                }
            }
        }
        for (member, end) in ended {
            self.end(member, end);
        }
        self.cursor = txn.seq;
        queued
    }

    /// Ends every subscriber with `reason`.
    pub(crate) fn halt(&mut self, reason: &HaltReason) {
        self.end_all(&End::Halted(reason.clone()));
    }

    /// Ends every active subscriber with [`End::Reset`] after history
    /// retention pruned `(after, through]` and advances the cursor to at
    /// least `through` so the tailer keeps serving later commits.
    pub(crate) fn reset_past_pruned(&mut self, after: u64, through: u64) {
        self.end_all(&End::Reset { after, through });
        let to = Seq::from(through);
        if to > self.cursor {
            self.cursor = to;
        }
    }

    fn end_all(&mut self, end: &End) {
        let all: Vec<Key> = self.subs.iter().map(|(key, _)| key).collect();
        for key in all {
            self.end(key, Some(end.clone()));
        }
    }

    /// Each candidate group's events of `txn`, in document order, and the
    /// groups whose filter failed.
    fn test(&mut self, txn: &DecodedTxn) -> (Vec<Hits>, Vec<(Key, FilterFailure)>) {
        self.pass += 1;
        let pass = self.pass;
        let mut hits: Vec<Hits> = Vec::new();
        let mut failed = Vec::new();
        for (index, doc) in txn.docs.iter().enumerate() {
            let types = doc.bodies().map_or([None, None], |bodies| {
                [&bodies.before, &bodies.after].map(|body| {
                    body.as_ref()
                        .and_then(|body| body.value.get("_type")?.as_str())
                })
            });
            for key in self.index.candidates(&doc.id_text, types) {
                let Some(group) = self.groups.get_mut(key) else {
                    continue;
                };
                if group.pass == pass && group.last_doc == Some(index) {
                    continue;
                }
                if group.pass != pass {
                    group.pass = pass;
                    group.slot = hits.len();
                    hits.push((key, Vec::new()));
                }
                group.last_doc = Some(index);
                match transition_of(&group.filter, &group.visible, txn, index) {
                    Ok(Some(matched)) => hits[group.slot].1.push(matched),
                    Ok(None) => {}
                    Err(error) => failed.push((key, error)),
                }
            }
        }
        (hits, failed)
    }

    fn end_group(&mut self, group: Key, end: &End) {
        let Some(group) = self.groups.get(group) else {
            return;
        };
        let mut members = Vec::with_capacity(group.live_count());
        members.extend(group.live_members(&self.subs).map(|(key, _)| key));
        for member in members {
            self.end(member, Some(end.clone()));
        }
    }

    /// Removes subscriber `key`, recording how it ended first (`None`: its
    /// client went away). Dropping its sender ends its stream after what
    /// it already queued.
    fn end(&mut self, key: Key, end: Option<End>) {
        if let Some(sub) = self.unsubscribe(key)
            && let Some(end) = end
        {
            sub.finish(end);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use liberty_core::{ApiVersion, ListenLimits};
    use liberty_groq::parse;
    use liberty_store::{ReadAccess, ReadGrant, Seq};
    use liberty_wire::ListenVisibility;

    use super::{DatasetCore, End, FilterFailure, HaltReason, Key, Subscriber};
    use crate::core::delivery::NodeBudget;
    use crate::core::subscriber::Live;
    use crate::error::{CutOff, InterruptReason};
    use crate::filter::ListenFilter;
    use crate::spec::{EventShape, ListenerSpec, Visible};

    fn make_grant(filter: &str, identity: Option<&str>) -> ReadGrant {
        let query = Arc::new(parse(filter).unwrap());
        ReadGrant::from_compiled(
            None,
            false,
            vec![(filter.to_owned(), query)],
            liberty_groq::Caller {
                identity: identity.map(Arc::from),
                sanity: None,
            },
        )
    }

    fn subscriber(filter: &Arc<ListenFilter>, grant: ReadGrant) -> Subscriber {
        channel(filter, grant).0
    }

    fn channel(filter: &Arc<ListenFilter>, grant: ReadGrant) -> (Subscriber, Live) {
        let budget = NodeBudget::new(&ListenLimits::DEFAULT).subscriber();
        Subscriber::channel(spec(filter, ReadAccess::Granted(grant)), budget, 4)
    }

    fn spec(filter: &Arc<ListenFilter>, access: ReadAccess) -> ListenerSpec {
        ListenerSpec {
            filter: Arc::clone(filter),
            visible: Visible::new(access, false),
            shape: EventShape {
                result: false,
                previous: false,
                mutations: false,
                effects: false,
                visibility: ListenVisibility::Query,
            },
        }
    }

    fn compile(query: &str) -> Arc<ListenFilter> {
        let api: ApiVersion = "v2021-10-21".parse().unwrap();
        Arc::new(crate::filter::compile::tests::filter(query, api).unwrap())
    }

    #[test]
    fn cancellation_and_stale_terminal_events_cannot_end_a_replacement() {
        let mut core = DatasetCore::new(Seq::from(0));
        let filter = compile("*");
        let grant = make_grant("true", None);
        let (first, mut finished) = channel(&filter, grant.clone());
        let (old, _) = core.subscribe(first);
        let cutoff = End::Lagged(CutOff::QueueFull);
        core.end(old, Some(cutoff.clone()));
        let (second, pending) = channel(&filter, grant.clone());
        core.subscribe(second);
        core.end(
            old,
            Some(End::Filter(FilterFailure::MissingBodies(
                "late".parse().unwrap(),
            ))),
        );
        assert!(finished.queue.is_closed());
        assert!(matches!(
            finished.terminal_reason(),
            End::Lagged(CutOff::QueueFull)
        ));
        assert!(!pending.queue.is_closed());
        assert!(!core.is_idle());

        // Cancellation racing a halt must leave other readers' reasons intact.
        let (third, mut active) = channel(&filter, grant);
        core.subscribe(third);
        drop(pending);
        let reason = HaltReason::LogGap { after: 0, found: 2 };
        core.halt(&reason);
        assert!(core.is_idle());
        assert!(matches!(
            active.terminal_reason(),
            End::Halted(HaltReason::LogGap { after: 0, found: 2 })
        ));
    }

    #[test]
    fn a_tailer_lost_without_an_end_reason_interrupts_the_stream() {
        let (sub, mut live) = channel(&compile("*"), make_grant("true", None));
        drop(sub);
        assert!(live.queue.is_closed());
        assert!(matches!(
            live.terminal_reason(),
            End::Interrupted(InterruptReason::TailerStopped)
        ));
    }

    /// The listener requests no body fields, but its visibility filter
    /// still needs each candidate's body. A wider group can come and go.
    #[test]
    fn body_demand_tracks_filtered_grants_across_subscriptions() {
        let mut core = DatasetCore::new(Seq::from(0));
        let grant = make_grant("author._ref == $identity", Some("u-alice"));
        let (one, _) = core.subscribe(subscriber(&compile("*[_id in ['a']]"), grant.clone()));
        assert!(core.body_filter()("a"));
        assert!(!core.body_filter()("b"));
        let (every, _) = core.subscribe(subscriber(&compile("*"), grant));
        assert!(core.body_filter()("b"));
        core.unsubscribe(every);
        assert!(core.body_filter()("a"));
        assert!(!core.body_filter()("b"));
        core.unsubscribe(one);
        assert!(!core.body_filter()("a"));
    }

    #[test]
    fn group_of_deduplicates_equal_grants_and_separates_distinct_ones() {
        let mut core = DatasetCore::new(Seq::from(0));
        let filter = compile("*");

        let alice_a = make_grant("author._ref == $identity", Some("u-alice"));
        let alice_b = make_grant("author._ref == $identity", Some("u-alice"));
        let bob = make_grant("author._ref == $identity", Some("u-bob"));

        let (k1, _) = core.subscribe(subscriber(&filter, alice_a));
        let (k2, _) = core.subscribe(subscriber(&filter, alice_b));
        assert_eq!(core.group_of.len(), 1, "equal grants share one O(1) group");

        let (k3, _) = core.subscribe(subscriber(&filter, bob));
        assert_eq!(
            core.group_of.len(),
            2,
            "distinct identities get distinct groups"
        );

        core.unsubscribe(k1);
        assert_eq!(core.group_of.len(), 2);
        core.unsubscribe(k2);
        assert_eq!(core.group_of.len(), 1);
        core.unsubscribe(k3);
        assert!(core.group_of.is_empty());
    }

    #[test]
    fn draining_one_group_only_scans_a_linear_number_of_member_slots() {
        let mut core = DatasetCore::new(Seq::from(0));
        let filter = compile("*");
        let grant = make_grant("true", None);
        let mut scanned = 0;
        let count = 1024;
        let keys: Vec<_> = (0..count)
            .map(|_| core.subscribe(subscriber(&filter, grant.clone())).0)
            .collect();
        let group = *core.group_of.values().next().unwrap();
        for (removed, key) in keys.into_iter().enumerate() {
            let before = core.groups.get(group).unwrap().members.len();
            assert!(core.unsubscribe(key).is_some());
            let after = core.groups.get(group).map_or(0, |g| g.members.len());
            // Charge the full vector whenever the ordered list shrinks.
            if before != after {
                scanned += before;
            }
            assert!(after <= 2 * (count - removed - 1));
        }
        assert!(
            scanned <= 2 * count,
            "{scanned} member slots for {count} removals"
        );
        assert!(core.is_idle());
        assert!(core.group_of.is_empty());
    }

    fn register(
        core: &mut DatasetCore,
        filter: &Arc<ListenFilter>,
        budget: &NodeBudget,
    ) -> (Key, Live) {
        let (subscriber, live) =
            Subscriber::channel(spec(filter, ReadAccess::All), budget.subscriber(), 1);
        (core.subscribe(subscriber).0, live)
    }

    #[test]
    fn node_budget_goes_to_the_first_survivor_after_removal_and_slot_reuse() {
        let mut core = DatasetCore::new(Seq::from(0));
        let budget = NodeBudget::new(&ListenLimits {
            listen_buffer_total_bytes: 1,
            ..ListenLimits::DEFAULT
        });
        let filter = compile("*");
        let (first, _) = register(&mut core, &filter, &budget);
        let (winner, mut oldest) = register(&mut core, &filter, &budget);
        let (third, _) = register(&mut core, &filter, &budget);
        let (fourth, _) = register(&mut core, &filter, &budget);
        let (fifth, _) = register(&mut core, &filter, &budget);
        core.unsubscribe(first);
        core.unsubscribe(third);
        let (_, mut later) = register(&mut core, &filter, &budget);
        core.unsubscribe(fourth); // Three removals among six entries.
        core.unsubscribe(fifth);
        let (_, mut newest) = register(&mut core, &filter, &budget);
        assert!(core.unsubscribe(third).is_none());
        let txn = Arc::new(crate::event::decoded::tests::authorless_create());
        assert_eq!(core.deliver(&txn), 1);
        assert_eq!(oldest.queue.try_recv().unwrap().txn.seq, txn.seq);
        for rejected in [&mut later, &mut newest] {
            assert!(matches!(
                rejected.terminal_reason(),
                End::Lagged(CutOff::NodeBytes)
            ));
        }
        core.unsubscribe(winner);
        assert!(core.is_idle());
    }

    #[test]
    fn reusing_a_vacancy_in_another_group_cannot_deliver_or_end_that_listener() {
        let mut core = DatasetCore::new(Seq::from(0));
        let budget = NodeBudget::new(&ListenLimits::DEFAULT);
        let filter = compile("*");
        let (_, mut first) = register(&mut core, &filter, &budget);
        let (vacated, _) = register(&mut core, &filter, &budget);
        let (_, mut last) = register(&mut core, &filter, &budget);
        let group = *core.group_of.values().next().unwrap();
        core.unsubscribe(vacated);
        let other_filter = compile("*[_id in ['b']]");
        let (other, mut outside) = register(&mut core, &other_filter, &budget);

        let txn = Arc::new(crate::event::decoded::tests::authorless_create());
        assert_eq!(core.deliver(&txn), 2);
        let doc_id: liberty_core::DocumentId = "doc-1".parse().unwrap();
        let reason = End::Filter(FilterFailure::MissingBodies(doc_id.clone()));
        core.end_group(group, &reason);
        for listener in [&mut first, &mut last] {
            assert_eq!(listener.queue.try_recv().unwrap().txn.seq, txn.seq);
            assert!(matches!(
                listener.terminal_reason(),
                End::Filter(FilterFailure::MissingBodies(ref id)) if id == &doc_id
            ));
        }
        assert!(matches!(
            outside.queue.try_recv(),
            Err(tokio::sync::mpsc::error::TryRecvError::Empty)
        ));
        assert!(!outside.queue.is_closed());
        assert!(core.unsubscribe(other).is_some());
        assert!(core.is_idle());
    }

    #[test]
    fn reset_past_pruned_ends_active_listeners_and_advances_cursor() {
        let mut core = DatasetCore::new(Seq::from(1));
        let budget = NodeBudget::new(&ListenLimits::DEFAULT);
        let filter = compile("*");
        let (_, mut first) = register(&mut core, &filter, &budget);
        let (_, mut second) = register(&mut core, &filter, &budget);

        core.reset_past_pruned(1, 5);
        assert!(core.is_idle());
        assert_eq!(core.cursor(), Seq::from(5));
        assert!(matches!(
            first.terminal_reason(),
            End::Reset {
                after: 1,
                through: 5,
            }
        ));
        assert!(matches!(
            second.terminal_reason(),
            End::Reset {
                after: 1,
                through: 5,
            }
        ));

        let (reconnected, mut live) = register(&mut core, &filter, &budget);
        assert!(!core.is_idle());
        let mut txn = crate::event::decoded::tests::authorless_create();
        txn.seq = Seq::from(6);
        let txn = Arc::new(txn);
        assert_eq!(core.deliver(&txn), 1);
        assert_eq!(live.queue.try_recv().unwrap().txn.seq, Seq::from(6));
        assert_eq!(core.cursor(), Seq::from(6));
        assert!(core.unsubscribe(reconnected).is_some());
    }
}
