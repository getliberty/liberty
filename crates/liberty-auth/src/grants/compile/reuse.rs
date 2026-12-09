//! Request-independent GROQ filter plans. The current assignment controls
//! permissions, and the evaluator supplies the request identity. Each plan
//! lookup counts a hit or a miss, each eviction an eviction
//! ([`GrantCompiler::stats`], exported as `liberty.cache.*` with
//! `liberty.cache.name` = `grant_filter`).

use std::sync::Arc;

use liberty_core::ProjectId;
use liberty_core::telemetry::{CacheStats, CacheTally, CountEvictions};
use quick_cache::sync::Cache;
use quick_cache::{DefaultHashBuilder, UnitWeighter};

use super::{CompiledGrants, FilterPlan, GrantError, RoleDefinition, compile_filter};

// Bound retained plans and input length independently. Long expressions
// receive the same validation, without displacing shorter hot predicates.
const PLAN_CAPACITY: usize = 256;
const MAX_FILTER_BYTES: usize = 512;

type Key = (ProjectId, Box<str>);

/// Match the owned tuple's field order and hash without copying either key.
#[derive(Hash)]
struct KeyRef<'a>(&'a ProjectId, &'a str);

impl quick_cache::Equivalent<Key> for KeyRef<'_> {
    fn equivalent(&self, key: &Key) -> bool {
        self.0 == &key.0 && self.1 == key.1.as_ref()
    }
}

/// Per-reader cache of validated filter syntax. No memberships, permission
/// sets, user identities, evaluated results or database snapshots are held.
/// Human review: a project and exact source text identify a plan only while
/// parsing options and validation are constant across all requests.
pub struct GrantCompiler {
    plans: Cache<Key, FilterPlan, UnitWeighter, DefaultHashBuilder, CountEvictions>,
    stats: Arc<CacheStats>,
}

impl Default for GrantCompiler {
    fn default() -> Self {
        let stats = Arc::new(CacheStats::new());
        Self {
            plans: Cache::with(
                PLAN_CAPACITY,
                PLAN_CAPACITY as u64,
                UnitWeighter,
                DefaultHashBuilder::default(),
                CountEvictions(Arc::clone(&stats)),
            ),
            stats,
        }
    }
}

impl GrantCompiler {
    /// Build fresh grants, reusing only the two immutable queries per filter.
    /// O(total source bytes) on a warm hit. Concurrent misses for one key
    /// share a synchronous compile with no I/O or async work under the guard.
    pub fn compile(
        &self,
        project: &ProjectId,
        definition: &RoleDefinition,
    ) -> Result<CompiledGrants, GrantError> {
        CompiledGrants::compile_with(definition, |filter, options| {
            let build = || compile_filter(filter, options);
            if filter.len() > MAX_FILTER_BYTES {
                self.stats.miss();
                return build();
            }
            if let Some(plan) = self.plans.get(&KeyRef(project, filter)) {
                self.stats.hit();
                return Ok(plan);
            }
            self.stats.miss();
            self.plans
                .get_or_insert_with(&(project.clone(), filter.into()), build)
        })
    }

    /// Its plan lookups and evictions so far (`liberty.cache.*`).
    pub fn stats(&self) -> CacheTally {
        self.stats.tally()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{GrantCompiler, MAX_FILTER_BYTES, PLAN_CAPACITY};
    use crate::{GrantSpec, Permission, PermissionSet, RoleDefinition, RoleName};

    fn role(filter: &str, permission: Permission) -> RoleDefinition {
        RoleDefinition {
            name: RoleName::new("desk").unwrap(),
            title: "Desk".to_owned(),
            grants: vec![GrantSpec {
                filter: filter.to_owned(),
                permissions: PermissionSet::from_slice(&[permission]),
            }],
        }
    }

    #[test]
    fn filter_plan_reuse_does_not_reuse_permissions() {
        let filter = "owner == $identity";
        let compiler = GrantCompiler::default();
        let project = "p1".parse().unwrap();
        let a = compiler
            .compile(&project, &role(filter, Permission::Read))
            .unwrap();
        let b = compiler
            .compile(&project, &role(filter, Permission::Update))
            .unwrap();
        assert!(a.has_permission(Permission::Read));
        assert!(!b.has_permission(Permission::Read));
        assert!(b.has_permission(Permission::Update));
        assert!(Arc::ptr_eq(&a.grants[0].expr, &b.grants[0].expr));
        assert!(Arc::ptr_eq(&a.grants[0].scan, &b.grants[0].scan));
    }

    #[test]
    fn filter_plan_scope_and_eligibility() {
        let compiler = GrantCompiler::default();
        let compile = |project: &str, filter: &str| {
            compiler.compile(&project.parse().unwrap(), &role(filter, Permission::Read))
        };
        let a = compile("p1", "true").unwrap();
        for change in [compile("p2", "true"), compile("p1", "false")] {
            assert!(!Arc::ptr_eq(
                &a.grants[0].expr,
                &change.unwrap().grants[0].expr
            ));
        }
        let long = format!("true//{}", "x".repeat(MAX_FILTER_BYTES));
        let b = compile("p1", &long).unwrap();
        let c = compile("p1", &long).unwrap();
        assert_eq!(b, c);
        assert!(!Arc::ptr_eq(&b.grants[0].expr, &c.grants[0].expr));
        let count = compiler.plans.len();
        for _ in 0..2 {
            assert!(compile("p1", "author->name").is_err());
        }
        assert_eq!(compiler.plans.len(), count);
    }

    #[test]
    fn plan_lookups_and_evictions_are_counted() {
        let compiler = GrantCompiler::default();
        let project = "p1".parse().unwrap();
        let compile = |filter: &str| {
            compiler
                .compile(&project, &role(filter, Permission::Read))
                .unwrap()
        };
        compile("true");
        compile("true");
        let long = format!("true//{}", "x".repeat(MAX_FILTER_BYTES));
        compile(&long);
        let stats = compiler.stats();
        assert_eq!((stats.hits, stats.misses, stats.evictions), (1, 2, 0));
        let distinct = PLAN_CAPACITY * 4;
        for n in 0..distinct {
            compile(&format!("rank == {n}"));
        }
        let stats = compiler.stats();
        assert_eq!(stats.misses, 2 + distinct as u64);
        assert!(stats.evictions > 0, "nothing was evicted");
        assert_eq!(
            stats.evictions,
            1 + distinct as u64 - compiler.plans.len() as u64
        );
    }
}
