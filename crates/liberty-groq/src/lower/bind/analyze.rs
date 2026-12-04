//! Post-lowering parameter analysis: records live parameter slots (first-use
//! span + direct `match` pattern uses) and decides whether an [`Ir`] can
//! evaluate directly without cloning (`Ir::direct_params`).

use std::convert::Infallible;

use crate::ir::{Func, Ir, Node, NodeKind, ParamSlot, node_kinds, spec};
use crate::pipe::{PipeArg, PipeFunc, Scored, scored_mut};
use crate::semantics::MatchRules;
use crate::syntax::Span;

/// Records live parameter slots (first-use span + direct `match` pattern
/// uses) and decides whether `ir` can evaluate directly without cloning
/// (`O(nodes)`).
pub(crate) fn finalize_params(ir: &mut Ir) {
    if ir.params.is_empty() {
        ir.direct_params = true;
        return;
    }
    let summary = analyze_node(&mut ir.root, &mut ir.params, false);
    ir.direct_params = ir.param_keys.is_empty() && !summary.needs_clone;
}

#[derive(Clone, Copy, Default)]
struct ParamSummary {
    has_param: bool,
    foldable: bool,
    needs_clone: bool,
}

fn analyze_node(node: &mut Node, params: &mut [ParamSlot], in_score: bool) -> ParamSummary {
    if let NodeKind::Match {
        text,
        pattern,
        compiled,
        rules,
    } = &mut node.kind
    {
        return analyze_match(text, pattern, compiled.is_some(), *rules, params, in_score);
    }
    match &mut node.kind {
        NodeKind::Const(_) => ParamSummary {
            has_param: false,
            foldable: true,
            needs_clone: false,
        },
        NodeKind::Param(slot) => record_param(*slot, node.span, params),
        NodeKind::ParamBracket { .. } => {
            walk_children(node, params);
            ParamSummary {
                has_param: true,
                foldable: false,
                needs_clone: true,
            }
        }
        NodeKind::Pipe {
            base,
            func: PipeFunc::Score,
            args,
        } => analyze_score_pipe(base, args, params),
        NodeKind::Call { func, .. } => analyze_call(*func, node, params),
        node_kinds!(operators, steps) => {
            let (any_param, all_const, any_clone) = walk_children(node, params);
            ParamSummary {
                has_param: any_param,
                foldable: all_const,
                needs_clone: any_clone || (all_const && any_param),
            }
        }
        _ => {
            let (any_param, _, any_clone) = walk_children(node, params);
            ParamSummary {
                has_param: any_param,
                foldable: false,
                needs_clone: any_clone,
            }
        }
    }
}

fn record_param(slot: usize, span: Span, params: &mut [ParamSlot]) -> ParamSummary {
    if let Some(entry) = params.get_mut(slot)
        && !entry.live
    {
        entry.live = true;
        entry.span = span;
    }
    ParamSummary {
        has_param: true,
        foldable: true,
        needs_clone: false,
    }
}

fn analyze_score_pipe(
    base: &mut Node,
    args: &mut [PipeArg],
    params: &mut [ParamSlot],
) -> ParamSummary {
    let mut summary = analyze_node(base, params, false);
    for arg in args.iter_mut() {
        let s = analyze_scored(arg.node_mut(), params);
        summary.has_param |= s.has_param;
        summary.needs_clone |= s.needs_clone;
    }
    summary.foldable = false;
    summary
}

fn analyze_call(func: Func, node: &mut Node, params: &mut [ParamSlot]) -> ParamSummary {
    let (any_param, all_const, any_clone) = walk_children(node, params);
    let is_geo_param = matches!(func, Func::Geo(_)) && any_param;
    let is_pure = spec(func).is_some_and(|s| s.pure);
    ParamSummary {
        has_param: any_param,
        foldable: is_pure && all_const,
        needs_clone: any_clone || is_geo_param || (is_pure && all_const && any_param),
    }
}

fn analyze_match(
    text: &mut Node,
    pattern: &mut Node,
    has_compiled: bool,
    rules: MatchRules,
    params: &mut [ParamSlot],
    in_score: bool,
) -> ParamSummary {
    let t = analyze_node(text, params, false);
    let p = analyze_node(pattern, params, false);
    let mut needs_clone = t.needs_clone || p.needs_clone;
    if !has_compiled {
        if let NodeKind::Param(slot) = pattern.kind {
            if let Some(entry) = params.get_mut(slot) {
                entry.match_use.record(rules);
            }
        } else if p.foldable && p.has_param {
            needs_clone = true;
        }
    }
    let both_const = t.foldable && p.foldable;
    let has_param = t.has_param || p.has_param;
    if !in_score && both_const && has_param {
        needs_clone = true;
    }
    ParamSummary {
        has_param,
        foldable: !in_score && both_const,
        needs_clone,
    }
}

fn analyze_scored(node: &mut Node, params: &mut [ParamSlot]) -> ParamSummary {
    match scored_mut(node) {
        None => analyze_node(node, params, false),
        Some(Scored::And(left, right) | Scored::Or(left, right)) => {
            let l = analyze_scored(left, params);
            let r = analyze_scored(right, params);
            ParamSummary {
                has_param: l.has_param || r.has_param,
                foldable: false,
                needs_clone: l.needs_clone || r.needs_clone,
            }
        }
        Some(Scored::Boost { inner, amount }) => {
            let i = analyze_scored(inner, params);
            let a = analyze_node(amount, params, false);
            ParamSummary {
                has_param: i.has_param || a.has_param,
                foldable: false,
                needs_clone: i.needs_clone || a.needs_clone,
            }
        }
        Some(Scored::Match { .. }) => analyze_node(node, params, true),
    }
}

fn walk_children(node: &mut Node, params: &mut [ParamSlot]) -> (bool, bool, bool) {
    let mut any_param = false;
    let mut all_const = true;
    let mut any_clone = false;
    let Ok(()) = node.try_for_each_child_mut::<Infallible>(&mut |child| {
        let s = analyze_node(child, params, false);
        any_param |= s.has_param;
        all_const &= s.foldable;
        any_clone |= s.needs_clone;
        Ok(())
    });
    (any_param, all_const, any_clone)
}
