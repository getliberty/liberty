//! Rope arrays against a `Vec` model: random sequences of slices, inserts,
//! removals, pushes and element edits give the same elements as the model,
//! and never change a snapshot taken earlier.

use liberty_value::{Array, Value};
use proptest::prelude::*;

#[derive(Debug, Clone)]
enum Op {
    Push,
    Insert(usize),
    Remove(usize),
    Set(usize),
    /// Keep a clone of the current array and its model.
    Snapshot,
    /// Replace the current array by slices of it and of snapshots:
    /// `(source, start, len)`, each wrapped into range.
    Slices(Vec<(usize, usize, usize)>),
}

fn op() -> impl Strategy<Value = Op> {
    let slice = (any::<usize>(), any::<usize>(), any::<usize>());
    prop_oneof![
        Just(Op::Push),
        any::<usize>().prop_map(Op::Insert),
        any::<usize>().prop_map(Op::Remove),
        any::<usize>().prop_map(Op::Set),
        Just(Op::Snapshot),
        prop::collection::vec(slice, 1..6).prop_map(Op::Slices),
    ]
}

fn numbers(array: &Array) -> Vec<f64> {
    array.iter().map(|v| v.as_f64().unwrap()).collect()
}

struct State {
    array: Array,
    model: Vec<f64>,
    snapshots: Vec<(Array, Vec<f64>)>,
    next: f64,
}

impl State {
    fn fresh(&mut self) -> f64 {
        self.next += 1.0;
        self.next
    }

    fn apply(&mut self, op: &Op) {
        let len = self.model.len();
        match op {
            Op::Push => {
                let n = self.fresh();
                self.array.push(Value::from(n));
                self.model.push(n);
            }
            Op::Insert(at) => {
                let (at, n) = (at % (len + 1), self.fresh());
                self.array.insert(at, Value::from(n)).unwrap();
                self.model.insert(at, n);
            }
            Op::Remove(at) if len > 0 => {
                let at = at % len;
                let removed = self.array.remove(at).and_then(|v| v.as_f64());
                assert_eq!(removed, Some(self.model.remove(at)));
            }
            Op::Set(at) if len > 0 => {
                let (at, n) = (at % len, self.fresh());
                *self.array.get_mut(at).unwrap() = Value::from(n);
                self.model[at] = n;
            }
            Op::Remove(_) | Op::Set(_) => {}
            Op::Snapshot => self
                .snapshots
                .push((self.array.clone(), self.model.clone())),
            Op::Slices(parts) => self.slices(parts),
        }
    }

    fn slices(&mut self, parts: &[(usize, usize, usize)]) {
        let mut builder = Array::builder();
        let mut model = Vec::new();
        for &(source, start, len) in parts {
            let (array, items) = match source % (self.snapshots.len() + 1) {
                0 => (&self.array, &self.model),
                i => {
                    let (array, items) = &self.snapshots[i - 1];
                    (array, items)
                }
            };
            let start = start % (items.len() + 1);
            let end = start + len % (items.len() - start + 1);
            builder.append_slice(array, start..end).unwrap();
            model.extend_from_slice(&items[start..end]);
        }
        assert_eq!(builder.len(), model.len());
        self.array = builder.build();
        self.model = model;
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 512, ..ProptestConfig::default() })]

    #[test]
    fn behaves_like_a_vec(base in 0_u32..400, ops in prop::collection::vec(op(), 1..60)) {
        let model: Vec<f64> = (0..base).map(f64::from).collect();
        let mut state = State {
            array: model.iter().map(|n| Value::from(*n)).collect(),
            model,
            snapshots: Vec::new(),
            next: 1e6,
        };
        for op in &ops {
            state.apply(op);
            prop_assert_eq!(state.array.len(), state.model.len());
            prop_assert_eq!(numbers(&state.array), state.model.clone());
            if let Some(last) = state.model.len().checked_sub(1) {
                prop_assert_eq!(state.array.get(last).and_then(Value::as_f64), Some(state.model[last]));
            }
            prop_assert!(state.array.get(state.model.len()).is_none());
        }
        for (array, model) in &state.snapshots {
            prop_assert_eq!(&numbers(array), model);
        }
    }
}
