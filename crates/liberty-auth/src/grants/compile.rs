//! Compiling a [`RoleDefinition`]'s GROQ grant filters once per `(project, role)`
//! into [`CompiledGrants`]. Human review: grants.
//!
//! Reuses `liberty-groq`'s parser, lowerer and pushdown analyzer (`Probe`) —
//! never a second GROQ parser or AST walker.
//! - `reuse`: bounded per-project filter plans.

mod reuse;

pub use reuse::GrantCompiler;

use std::sync::Arc;

use liberty_groq::{
    Caller, EvalContext, MemorySource, Object, ParseOptions, Probe, Query, ScanRequest, Value,
    evaluate_at, parse_with,
};
use liberty_store::ReadGrant;

use super::{GrantError, PermissionSet, RoleDefinition, RoleName};

/// One compiled grant rule: its original filter text, permissions, standalone
/// document predicate query (`evaluate_at`), and wrapped scan query
/// (`*[true && (\n...\n)]`) for pushdown constraint extraction.
#[derive(Debug, Clone)]
pub(super) struct CompiledGrant {
    pub(super) filter: String,
    pub(super) permissions: PermissionSet,
    pub(super) expr: Arc<Query>,
    pub(super) scan: Arc<Query>,
}

/// A role's compiled grant filters, ready for repeated read and write
/// evaluation (compile-once, run-many; M5 Task G1). Cheap to clone (`O(1)`).
#[derive(Debug, Clone)]
pub struct CompiledGrants {
    pub(super) role: RoleName,
    pub(super) grants: Arc<[CompiledGrant]>,
}

const _: () = {
    const fn send_sync<T: Send + Sync>() {}
    send_sync::<CompiledGrants>();
};

impl CompiledGrants {
    /// Compiles every grant filter of `definition` once through `liberty-groq`.
    ///
    /// Rejects invalid GROQ syntax, document scans (`*`), dereferences (`->`),
    /// clock calls (`now()`, `dateTime::now()`), undefined parameters (any
    /// `$param` other than `$identity`), and static runtime errors with
    /// [`GrantError::InvalidFilter`] — never fails open or silently falls back
    /// to deny-all.
    pub fn compile(definition: &RoleDefinition) -> Result<Self, GrantError> {
        Self::compile_with(definition, compile_filter)
    }

    fn compile_with(
        definition: &RoleDefinition,
        plan: impl Fn(&str, &ParseOptions) -> Result<FilterPlan, GrantError>,
    ) -> Result<Self, GrantError> {
        let options = ParseOptions::default();
        let compiled = definition
            .grants
            .iter()
            .map(|spec| {
                let FilterPlan { expr, scan } = plan(&spec.filter, &options)?;
                Ok(CompiledGrant {
                    filter: spec.filter.clone(),
                    permissions: spec.permissions,
                    expr,
                    scan,
                })
            })
            .collect::<Result<Vec<_>, GrantError>>()?;
        Ok(Self {
            role: definition.name.clone(),
            grants: Arc::from(compiled),
        })
    }

    /// The primary contributing role, for administrator checks.
    pub fn role_name(&self) -> &RoleName {
        &self.role
    }

    /// Number of compiled grant rules.
    pub fn grant_count(&self) -> usize {
        self.grants.len()
    }

    /// Whether any compiled grant rule in this role confers `permission`.
    pub fn has_permission(&self, permission: super::Permission) -> bool {
        self.grants
            .iter()
            .any(|grant| grant.permissions.contains(permission))
    }
}

impl PartialEq for CompiledGrants {
    fn eq(&self, other: &Self) -> bool {
        self.role == other.role
            && (Arc::ptr_eq(&self.grants, &other.grants)
                || (self.grants.len() == other.grants.len()
                    && self
                        .grants
                        .iter()
                        .zip(other.grants.iter())
                        .all(|(l, r)| l.filter == r.filter && l.permissions == r.permissions)))
    }
}

impl Eq for CompiledGrants {}

#[derive(Clone)]
struct FilterPlan {
    expr: Arc<Query>,
    scan: Arc<Query>,
}

fn compile_filter(filter: &str, options: &ParseOptions) -> Result<FilterPlan, GrantError> {
    let expr = parse_with(filter, options).map_err(|err| invalid(filter, err))?;
    let reads = expr.document_reads();
    if reads.scans > 0 || reads.derefs > 0 {
        return Err(GrantError::InvalidFilter {
            filter: filter.to_owned(),
            reason: "grant filters cannot scan `*` or dereference (`->`) other documents"
                .to_owned(),
        });
    }
    if expr.uses_clock() {
        return Err(GrantError::InvalidFilter {
            filter: filter.to_owned(),
            reason: "grant filters cannot call `now()` or `dateTime::now()`: compiled grants do not yet bind a request clock"
                .to_owned(),
        });
    }
    // `true && (\n...\n)` forces `Bracket::Filter` (even for scalar constants
    // like `"post"`, `0`, `1+2`, or bare `$identity`), and the newlines stop a
    // trailing `//` comment from consuming `)]`.
    let wrapped = format!("*[true && (\n{filter}\n)]");
    let scan = parse_with(&wrapped, options).map_err(|err| invalid(filter, err))?;
    let probe_cx = ReadGrant::eval_context(&Caller::default());
    probe_scan(&scan, &probe_cx, filter)?;
    let empty_doc = Value::Object(Arc::new(Object::default()));
    evaluate_at(&expr, &MemorySource::default(), &probe_cx, &empty_doc)
        .map_err(|err| invalid(filter, err))?;
    Ok(FilterPlan {
        expr: Arc::new(expr),
        scan: Arc::new(scan),
    })
}

/// Runs `liberty-groq`'s pushdown analysis on `scan` (`*[true && (\n{filter}\n)]`)
/// ([`Probe::single_scan`]), rejecting a filter that asks for no or more
/// than one [`ScanRequest`], or for a slice or `order(...)`.
pub(super) fn probe_scan(
    scan: &Query,
    cx: &EvalContext,
    filter: &str,
) -> Result<ScanRequest, GrantError> {
    let refusal = "a grant filter cannot dereference (`->`) other documents";
    let single = Probe::single_scan(scan, cx, refusal).map_err(|err| invalid(filter, err))?;
    let Some(request) = single else {
        return Err(GrantError::InvalidFilter {
            filter: filter.to_owned(),
            reason: "grant filter must produce a single scan predicate".to_owned(),
        });
    };
    if request.slice.is_some() || !request.order.is_empty() {
        return Err(GrantError::InvalidFilter {
            filter: filter.to_owned(),
            reason: "grant filter cannot include a slice or `order(...)`".to_owned(),
        });
    }
    Ok(request)
}

fn invalid(filter: &str, error: impl std::fmt::Display) -> GrantError {
    GrantError::InvalidFilter {
        filter: filter.to_owned(),
        reason: error.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use liberty_groq::{Caller, parse};
    use liberty_store::ReadGrant;

    use super::{GrantError, probe_scan};

    #[test]
    fn probe_scan_rejects_slices_and_order() {
        let cx = ReadGrant::eval_context(&Caller::default());
        for query in [
            "*[_type == 'post'][0..5]",
            "*[_type == 'post'] | order(_id asc)",
        ] {
            let scan = parse(query).unwrap();
            let err = probe_scan(&scan, &cx, query).unwrap_err();
            assert!(
                matches!(err, GrantError::InvalidFilter { ref reason, .. } if reason.contains("slice or `order(...)`")),
                "expected slice/order rejection for {query:?}, got {err:?}"
            );
        }
    }
}
