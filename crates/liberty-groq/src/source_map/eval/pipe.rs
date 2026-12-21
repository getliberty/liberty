//! Provenance-preserving `| order(...)` and `| score(...)` pipe functions.

use super::dispatch::{
    SourceMapState, TrackedScope, eval, eval_document_array, is_document_stream,
};
use super::stream;
use crate::Error;
use crate::eval::{Consumer, Evaluator, Flow};
use crate::ir::Node;
use crate::pipe::{PipeArg, PipeFunc, Scorer, Sorter, rank};
use crate::semantics::OrderRules;
use crate::source::DocumentSource;
use crate::source_map::model::{Provenance, Tracked};
use crate::value::Value;

pub(super) fn eval_pipe<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    state: &mut SourceMapState,
    node: &Node,
    base: &Node,
    func: PipeFunc,
    args: &[PipeArg],
    scope: &TrackedScope<'_>,
) -> Result<Tracked, Error> {
    match func {
        PipeFunc::Order(_) if is_document_stream(base) => eval_document_array(ev, node, scope),
        PipeFunc::Order(rules) => eval_order(ev, state, base, args, rules, scope),
        PipeFunc::Score => eval_score(ev, state, base, args, scope),
    }
}

/// Streams `base` into [`Sorter`] so items are charged once, not doubled, and
/// permutes each item's provenance along with its value. `O(N log N)`.
fn eval_order<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    state: &mut SourceMapState,
    base: &Node,
    args: &[PipeArg],
    rules: OrderRules,
    scope: &TrackedScope<'_>,
) -> Result<Tracked, Error> {
    ev.tick()?;
    let mut sorter = Sorter::new(args, rules);
    let mut provs = Vec::new();
    let is_array = match rules {
        OrderRules::Modern => {
            let mut add = |ev: &mut Evaluator<'_, S>, _: &mut SourceMapState, item: Tracked| {
                sorter.add(ev, &scope.eval, item.value)?;
                provs.push(item.prov);
                Ok(Flow::Continue(()))
            };
            stream::stream(ev, state, base, scope.as_root(), &mut add, Consumer::Whole)?
        }
        OrderRules::Legacy => {
            let tracked = eval(ev, state, base, scope)?;
            match tracked.value {
                Value::Null => return Ok(Tracked::untracked(Value::Null)),
                Value::Array(elements) => {
                    for (idx, element) in elements.iter().enumerate() {
                        sorter.add(ev, &scope.eval, element.clone())?;
                        provs.push(tracked.prov.elem(idx, element));
                    }
                    true
                }
                _ => return Ok(Tracked::untracked(Value::array(Vec::new()))),
            }
        }
    };
    if !is_array {
        return Ok(Tracked::untracked(Value::Null));
    }
    let (sorted, permutation) = sorter.finish_with_indices(ev)?;
    let sorted_provs: Vec<Provenance> = permutation
        .into_iter()
        .map(|orig| provs[orig].clone())
        .collect();
    Ok(Tracked::new(
        Value::array(sorted),
        Provenance::Array(sorted_provs.into()),
    ))
}

/// Evaluates `base | score(args)` preserving each surviving object's provenance
/// while masking the synthetic `_score` attribute. `O(N log N)`.
fn eval_score<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    state: &mut SourceMapState,
    base: &Node,
    args: &[PipeArg],
    scope: &TrackedScope<'_>,
) -> Result<Tracked, Error> {
    ev.tick()?;
    let mut scorer = Scorer::new(args);
    let mut scored: Vec<(f64, (Value, Provenance))> = Vec::new();
    let mut add = |ev: &mut Evaluator<'_, S>, _: &mut SourceMapState, item: Tracked| {
        if let Some((total, value)) = scorer.score(ev, &item.value, &scope.eval)? {
            scored.push((total, (value, item.prov.without_score())));
        }
        Ok(Flow::Continue(()))
    };
    let is_array = stream::stream(ev, state, base, scope.as_root(), &mut add, Consumer::Whole)?;
    if !is_array {
        return Ok(Tracked::untracked(Value::Null));
    }
    rank(&mut scored);
    let mut vals = Vec::with_capacity(scored.len());
    let mut provs = Vec::with_capacity(scored.len());
    for (_, (val, prov)) in scored {
        vals.push(val);
        provs.push(prov);
    }
    Ok(Tracked::new(
        Value::array(vals),
        Provenance::Array(provs.into()),
    ))
}
