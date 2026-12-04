//! The probes: each argument position's probe run once per GROQ version
//! its function exists in, and the check that the case table matches the
//! registry, position by position.

use super::elem::Elem;
use super::table::{Arg, CASES, Case, PIPE_CASES};
use crate::ir::Arity;
use crate::ir::func::{FUNCS, PIPE_FUNCS};
use crate::{
    DateTime, Error, EvalContext, GroqVersion, MemorySource, ParseOptions, evaluate, parse_with,
};

/// Times the probe calls the function: far over the step budget for any
/// function charged by the size of `@`, far under it for one that is not.
const ELEMENTS: usize = 1_000;
const MAX_STEPS: u64 = 100_000;
const VERSIONS: [GroqVersion; 2] = [GroqVersion::Modern, GroqVersion::Legacy];

/// One registered function: how a call names it, its arity, the GROQ
/// versions it exists in, and its case.
struct Row {
    callee: String,
    arity: Arity,
    versions: Vec<GroqVersion>,
    case: Option<&'static Case>,
}

fn rows() -> Vec<Row> {
    let functions = FUNCS.iter().map(|spec| Row {
        callee: if spec.namespace == "global" {
            spec.name.to_owned()
        } else {
            format!("{}::{}", spec.namespace, spec.name)
        },
        arity: spec.arity,
        versions: VERSIONS
            .into_iter()
            .filter(|version| spec.exists_in(*version))
            .collect(),
        case: CASES
            .iter()
            .find(|(namespace, name, _)| (*namespace, *name) == (spec.namespace, spec.name))
            .map(|(_, _, case)| case),
    });
    let pipes = PIPE_FUNCS.iter().map(|spec| Row {
        callee: spec.name.to_owned(),
        arity: spec.arity,
        versions: VERSIONS.to_vec(),
        case: PIPE_CASES
            .iter()
            .find(|(name, _)| *name == spec.name)
            .map(|(_, case)| case),
    });
    functions.chain(pipes).collect()
}

/// The argument positions a case must probe: every one a call may have,
/// the last of a variadic function standing for its repeated tail.
fn positions(arity: Arity) -> usize {
    match arity {
        Arity::Exact(n) | Arity::Between(_, n) => usize::from(n),
        Arity::AtLeast(n) => usize::from(n) + 1,
        Arity::Any => 1,
    }
}

/// The top-level arguments of the first call of `callee` in `expr`.
fn args_of<'e>(expr: &'e str, callee: &str) -> Option<Vec<&'e str>> {
    let open = format!("{callee}(");
    let start = expr.match_indices(&open).find_map(|(at, _)| {
        let before = expr[..at].chars().next_back();
        let boundary = before.is_none_or(|c| !(c.is_alphanumeric() || c == '_' || c == ':'));
        boundary.then_some(at + open.len())
    })?;
    let (mut depth, mut quoted, mut from) = (0_usize, false, start);
    let mut args = Vec::new();
    for (offset, c) in expr[start..].char_indices() {
        let at = start + offset;
        match c {
            '\'' => quoted = !quoted,
            _ if quoted => {}
            '(' | '[' | '{' => depth += 1,
            ')' if depth == 0 => {
                args.push(expr[from..at].trim());
                return Some(args);
            }
            ')' | ']' | '}' => depth = depth.checked_sub(1)?,
            ',' if depth == 0 => {
                args.push(expr[from..at].trim());
                from = at + 1;
            }
            _ => {}
        }
    }
    None
}

/// What is wrong with probe `position` of `callee`, if anything: `@` must
/// be in that argument and in no other.
fn misplaced(callee: &str, position: usize, arg: &Arg) -> Option<String> {
    let (Arg::Filter(_, expr) | Arg::Pipe(_, expr)) = arg else {
        return None;
    };
    let Some(args) = args_of(expr, callee) else {
        return Some(format!("{callee}: `{expr}` does not call it"));
    };
    let holding: Vec<usize> = (0..args.len())
        .filter(|&i| args.get(i).is_some_and(|arg| arg.contains('@')))
        .collect();
    (holding != [position])
        .then(|| format!("{callee}: `{expr}` must hold `@` in argument {position} only"))
}

/// The probe of `arg`: its parameter, the call it makes and its query;
/// `None` for an [`Arg::Constant`].
fn query(arg: &Arg) -> Option<(Elem, &'static str, String)> {
    let (elem, call, form) = match arg {
        Arg::Filter(elem, expr) => (*elem, *expr, format!("[({expr}) != 0]")),
        Arg::Pipe(elem, pipe) => (*elem, *pipe, format!(" {pipe}")),
        Arg::Constant(_) => return None,
    };
    let list = vec![format!("${}", elem.name()); ELEMENTS].join(", ");
    Some((elem, call, format!("count([{list}]{form})")))
}

/// What a probe ended in, `None` when at a limit as it must.
fn probe(version: GroqVersion, elem: Elem, query: &str) -> Option<String> {
    let options = ParseOptions {
        version,
        ..ParseOptions::default()
    };
    let parsed = match parse_with(query, &options) {
        Ok(parsed) => parsed,
        Err(error) => return Some(format!("does not parse: {error}")),
    };
    let mut cx = EvalContext::new(DateTime::EPOCH);
    cx.limits.max_steps = MAX_STEPS;
    cx.params.insert(elem.name().into(), elem.value());
    match evaluate(&parsed, &MemorySource::default(), &cx) {
        Err(Error::Limit(_)) => None,
        Ok(value) => Some(format!("finished: {value:?}")),
        Err(error) => Some(format!("failed: {error}")),
    }
}

#[test]
fn every_function_has_a_cost_case_for_every_argument() {
    let rows = rows();
    let mut wrong = Vec::new();
    for row in &rows {
        match row.case {
            None => wrong.push(format!("{}: no cost case", row.callee)),
            Some(Case::Constant(reason)) if reason.trim().is_empty() => {
                wrong.push(format!("{}: say why its work does not grow", row.callee));
            }
            Some(Case::Constant(_)) => {}
            Some(Case::Args(args)) => {
                if args.len() != positions(row.arity) {
                    wrong.push(format!(
                        "{}: {} argument probes for {} positions",
                        row.callee,
                        args.len(),
                        positions(row.arity)
                    ));
                }
                for (position, arg) in args.iter().enumerate() {
                    if matches!(arg, Arg::Constant(reason) if reason.trim().is_empty()) {
                        wrong.push(format!(
                            "{}: say why argument {position} is O(1)",
                            row.callee
                        ));
                    }
                    wrong.extend(misplaced(&row.callee, position, arg));
                }
            }
        }
    }
    let registered = |namespace: &str, name: &str| {
        FUNCS
            .iter()
            .any(|spec| (spec.namespace, spec.name) == (namespace, name))
    };
    wrong.extend(
        CASES
            .iter()
            .filter(|(namespace, name, _)| !registered(namespace, name))
            .map(|(namespace, name, _)| format!("{namespace}::{name}: not registered")),
    );
    wrong.extend(
        PIPE_CASES
            .iter()
            .filter(|(name, _)| !PIPE_FUNCS.iter().any(|spec| spec.name == *name))
            .map(|(name, _)| format!("| {name}(): not registered")),
    );
    assert!(wrong.is_empty(), "fix ir/cost_cases/table.rs: {wrong:#?}");
}

#[test]
fn every_argument_stops_at_a_limit_on_large_shared_input() {
    let mut wrong = Vec::new();
    for row in rows() {
        let Some(Case::Args(args)) = row.case else {
            continue;
        };
        for (arg, version) in args
            .iter()
            .flat_map(|arg| row.versions.iter().map(move |v| (arg, *v)))
        {
            let Some((elem, call, query)) = query(arg) else {
                continue;
            };
            if let Some(outcome) = probe(version, elem, &query) {
                let outcome: String = outcome.chars().take(120).collect();
                wrong.push(format!("{version:?} {call}: {outcome}"));
            }
        }
    }
    assert!(wrong.is_empty(), "not charged by input size: {wrong:#?}");
}

#[test]
fn a_probe_must_hold_the_element_in_its_own_argument() {
    let split = Arg::Filter(Elem::Text, "string::split(@, [',', ')'])");
    assert_eq!(misplaced("string::split", 0, &split), None);
    assert!(misplaced("string::split", 1, &split).is_some());
    let both = Arg::Filter(Elem::Text, "string::split(@, @)");
    assert!(misplaced("string::split", 0, &both).is_some());
    let other = Arg::Filter(Elem::Text, "lower(@)");
    assert!(misplaced("string::split", 0, &other).is_some());
    let namespaced = Arg::Filter(Elem::Text, "string::lower(@)");
    assert!(misplaced("lower", 0, &namespaced).is_some());
    assert_eq!(positions(Arity::AtLeast(1)), 2);
}
