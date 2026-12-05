//! Patches compiled once and applied to any number of documents.

use liberty_core::{DocumentId, Rev};
use liberty_value::MAX_DEPTH;

use crate::depth;
use crate::dmp;
use crate::error::{Error, LimitKind};
use crate::matcher::expression::is_attribute_reference;
use crate::matcher::start::Start;
use crate::ops::Operation;
use crate::patch::kind::{PatchOp, PatchOpKind};
use crate::patch::model::{Patch, Target};
use crate::path::Path;
use crate::semantics::Semantics;

/// A [`Patch`] with every path and `diffMatchPatch` text parsed and checked:
/// apply it with [`crate::apply`]. It holds no references and is `Send` and
/// `Sync`, so one compiled patch can be shared across threads.
#[derive(Debug, Clone)]
pub struct CompiledPatch {
    target: Target,
    /// The operations as given: the patch's wire form (`Serialize`).
    ops: Vec<PatchOp>,
    /// The text of the target id, written once here so that each
    /// application compares `_id` without formatting it.
    target_id: Option<String>,
    if_revision_id: Option<Rev>,
    steps: Vec<Step>,
    /// Step indices in [`Semantics::MutatorJs`] order.
    mutator_order: Vec<usize>,
    /// Step indices in [`Semantics::ContentLake`] order.
    lake_order: Vec<usize>,
}

/// A sequence of attributes is already an executable path. Other paths
/// need a matcher to resolve branches, indices or filters against the value.
#[derive(Debug, Clone)]
pub(super) enum Route {
    Attributes,
    Matcher(Start),
}

/// One path of one operation.
#[derive(Debug, Clone)]
pub(crate) struct Step {
    pub(crate) kind: PatchOpKind,
    pub(crate) path: Path,
    /// Where matching starts.
    pub(super) route: Route,
    pub(crate) operation: Operation,
    /// [`depth::of`] the deepest value the operation places.
    pub(crate) adds: usize,
}

impl Patch {
    /// Parses and checks every path and `diffMatchPatch` text. The values
    /// are shared with the compiled patch (an O(1) clone each), so the
    /// patch stays usable; [`Patch::into_compiled`] moves them instead.
    pub fn compile(&self) -> Result<CompiledPatch, Error> {
        self.clone().into_compiled()
    }

    /// [`Patch::compile`], consuming the patch.
    pub fn into_compiled(self) -> Result<CompiledPatch, Error> {
        let mut steps = Vec::new();
        for op in &self.ops {
            op_steps(op, &mut steps)?;
        }
        let order = |semantics: Semantics| {
            let mut order: Vec<usize> = (0..steps.len()).collect();
            // Stable: within an operation, paths keep the order written.
            order.sort_by_key(|&i| steps[i].kind.rank(semantics));
            order
        };
        let (mutator_order, lake_order) =
            (order(Semantics::MutatorJs), order(Semantics::ContentLake));
        let target_id = match &self.target {
            Target::Id(id) => Some(id.to_string()),
            Target::Query { .. } => None,
        };
        Ok(CompiledPatch {
            target: self.target,
            ops: self.ops,
            target_id,
            if_revision_id: self.if_revision_id,
            steps,
            mutator_order,
            lake_order,
        })
    }
}

impl CompiledPatch {
    /// The documents the patch selects.
    pub fn target(&self) -> &Target {
        &self.target
    }

    /// The `_id` the patch names, as text (`None` for a query patch).
    pub(crate) fn target_id(&self) -> Option<&str> {
        self.target_id.as_deref()
    }

    /// The `ifRevisionID` of the patch.
    pub fn if_revision_id(&self) -> Option<&Rev> {
        self.if_revision_id.as_ref()
    }

    /// The operations as given, in the order written.
    pub(crate) fn ops(&self) -> &[PatchOp] {
        &self.ops
    }

    /// Clones this compiled patch targeting `target_id` with `if_revision_id`,
    /// reusing the already-parsed paths, operations, and step order without
    /// recompiling. Cost: O(steps).
    pub(crate) fn retarget(&self, target_id: DocumentId, if_revision_id: Option<Rev>) -> Self {
        Self {
            target_id: Some(target_id.to_string()),
            target: Target::Id(target_id),
            ops: self.ops.clone(),
            if_revision_id,
            steps: self.steps.clone(),
            mutator_order: self.mutator_order.clone(),
            lake_order: self.lake_order.clone(),
        }
    }

    /// The steps in application order.
    pub(crate) fn steps(&self, semantics: Semantics) -> impl Iterator<Item = &Step> {
        let order = match semantics {
            Semantics::MutatorJs => &self.mutator_order,
            Semantics::ContentLake => &self.lake_order,
        };
        order.iter().filter_map(|&i| self.steps.get(i))
    }
}

/// One step. A placed value that nests deeper than [`MAX_DEPTH`] is
/// refused here: `liberty-value` checks parsed values, not values built
/// in code.
fn step(kind: PatchOpKind, path: &str, operation: Operation) -> Result<Step, Error> {
    let adds = match &operation {
        Operation::Set(value) | Operation::SetIfMissing(value) => depth::of(value),
        Operation::Insert(_, items) => items.iter().map(depth::of).max().unwrap_or(0),
        Operation::Unset | Operation::Inc(_) | Operation::DiffMatchPatch(_) => 0,
    };
    if adds > MAX_DEPTH {
        return Err(Error::Limit {
            op: Some(kind),
            path: Some(path.to_owned()),
            kind: LimitKind::DocumentDepth,
        });
    }
    let parsed = Path::parse(path)?;
    let route = if parsed.steps().iter().all(is_attribute_reference) {
        Route::Attributes
    } else {
        Route::Matcher(Start::of(&parsed).map_err(|fault| fault.into_error(kind, path))?)
    };
    Ok(Step {
        kind,
        path: parsed,
        route,
        operation,
        adds,
    })
}

/// Appends the steps of one operation to `steps`, its paths in the order
/// written. Values are O(1) clones; the operation itself is kept as the
/// patch's wire form.
fn op_steps(op: &PatchOp, steps: &mut Vec<Step>) -> Result<(), Error> {
    let kind = op.kind();
    match op {
        PatchOp::Set(map) => {
            for (path, value) in &map.0 {
                steps.push(step(kind, path, Operation::Set(value.clone()))?);
            }
        }
        PatchOp::SetIfMissing(map) => {
            for (path, value) in &map.0 {
                steps.push(step(kind, path, Operation::SetIfMissing(value.clone()))?);
            }
        }
        PatchOp::Unset(paths) => {
            for path in paths {
                steps.push(step(kind, path, Operation::Unset)?);
            }
        }
        PatchOp::Insert(insert) => steps.push(step(
            kind,
            &insert.path,
            Operation::Insert(insert.position, insert.items.clone()),
        )?),
        PatchOp::Inc(map) => {
            for (path, delta) in &map.0 {
                steps.push(step(kind, path, Operation::Inc(*delta))?);
            }
        }
        PatchOp::Dec(map) => {
            for (path, delta) in &map.0 {
                steps.push(step(kind, path, Operation::Inc(-delta))?);
            }
        }
        PatchOp::DiffMatchPatch(map) => {
            for (path, text) in &map.0 {
                let parsed = dmp::parse(text).map_err(|error| Error::DiffMatchPatch {
                    path: path.to_string(),
                    error,
                })?;
                steps.push(step(kind, path, Operation::DiffMatchPatch(parsed))?);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compare_routes(raw: serde_json::Value) {
        use crate::apply_with_report;
        let patch: Patch = serde_json::from_value(raw).unwrap();
        let direct = patch.into_compiled().unwrap();
        let mut general = direct.clone();
        for step in &mut general.steps {
            assert!(matches!(step.route, Route::Attributes));
            step.route = Route::Matcher(Start::of(&step.path).unwrap());
        }
        for semantics in [Semantics::MutatorJs, Semantics::ContentLake] {
            for field in ["null", "7", "[]", "{}", r#"{"b":3}"#, r#"{"b":[1]}"#] {
                let doc: liberty_value::Value =
                    format!(r#"{{"_id":"d","a":{field}}}"#).parse().unwrap();
                let run = |patch| {
                    apply_with_report(doc.clone(), patch, semantics)
                        .map(|(out, report)| (out.to_json_string(), report.work))
                        .map_err(|error| error.to_string())
                };
                assert_eq!(
                    run(&direct),
                    run(&general),
                    "{semantics:?} {field} {direct:?}"
                );
            }
        }
    }

    #[test]
    fn attribute_walk_preserves_matcher_results_errors_and_work() {
        use serde_json::json;
        for patch in [
            json!({"id":"d","set":{"a.b":1,"a.c.d":"title"},"unset":["a.b"]}),
            json!({"id":"d","setIfMissing":{"a.b.c":2}}),
            json!({"id":"d","inc":{"a.b":2},"dec":{"a.b":1}}),
            json!({"id":"d","unset":["a.b","a"]}),
            json!({"id":"d","insert":{"after":"a.b","items":[1]}}),
            json!({"id":"d","diffMatchPatch":{"a.b":""}}),
            json!({"id":"d","set":{("a.".repeat(MAX_DEPTH) + "b"):1}}),
        ] {
            compare_routes(patch);
        }
    }

    #[test]
    fn compiled_patches_cross_threads() {
        fn send_sync<T: Send + Sync>() {}
        send_sync::<CompiledPatch>();
    }
}
