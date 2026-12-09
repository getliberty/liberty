//! Evaluating [`CompiledGrants`] against documents, producing the store's
//! [`ReadGrant`] and the `/acl` wire rows (M5 Tasks G1, G2a and G2b).
//! Human review: grants.

use std::sync::Arc;

use liberty_core::DatasetScope;
use liberty_groq::{Caller, Constraint, MemorySource, Residual, Value, evaluate_at};
use liberty_store::{ReadGrant, WriteGrants};

use super::compile::probe_scan;
use super::{CompiledGrants, Grant, GrantError, Permission};
use crate::identity::Identity;

impl CompiledGrants {
    /// Whether this role grants `permission` on `doc` for `identity` in
    /// `scope` (binding `$identity` and `identity()` to the caller's user id,
    /// or `ANONYMOUS_IDENTITY` (`"<anonymous>"`) if anonymous, and
    /// `sanity::projectId()` / `sanity::dataset()` to `scope`).
    pub fn allows(
        &self,
        permission: Permission,
        doc: &Value,
        identity: &Identity,
        scope: &DatasetScope,
    ) -> Result<bool, GrantError> {
        let caller = Caller::in_dataset(scope, identity.user_id());
        let cx = ReadGrant::eval_context(&caller);
        let source = MemorySource::default();
        for grant in self.grants.iter() {
            if !grant.permissions.contains(permission) {
                continue;
            }
            let value = evaluate_at(&grant.expr, &source, &cx, doc).map_err(|err| {
                GrantError::Evaluate {
                    filter: grant.filter.clone(),
                    reason: err.to_string(),
                }
            })?;
            if value == Value::Bool(true) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Builds the store-consumable [`ReadGrant`] for `identity` in `scope`
    /// from every compiled grant holding [`Permission::Read`].
    pub fn read_grant(
        &self,
        identity: &Identity,
        scope: &DatasetScope,
    ) -> Result<ReadGrant, GrantError> {
        self.grant_for(Permission::Read, identity, scope)
    }

    /// Builds the store-consumable [`ReadGrant`] for `identity` in `scope`
    /// from every compiled grant holding [`Permission::History`] (enforcing
    /// per-document history grants across `/data/history/*`).
    pub fn history_grant(
        &self,
        identity: &Identity,
        scope: &DatasetScope,
    ) -> Result<ReadGrant, GrantError> {
        self.grant_for(Permission::History, identity, scope)
    }

    /// Builds the store-consumable [`WriteGrants`] for `identity` in `scope`
    /// from every compiled grant holding [`Permission::Create`],
    /// [`Permission::Update`], and [`Permission::EditHistory`].
    pub fn write_grants(
        &self,
        identity: &Identity,
        scope: &DatasetScope,
    ) -> Result<WriteGrants, GrantError> {
        let create = self.grant_for(Permission::Create, identity, scope)?;
        let update = self.grant_for(Permission::Update, identity, scope)?;
        let edit_history = self.grant_for(Permission::EditHistory, identity, scope)?;
        Ok(WriteGrants::new(create, update, edit_history))
    }

    fn grant_for(
        &self,
        permission: Permission,
        identity: &Identity,
        scope: &DatasetScope,
    ) -> Result<ReadGrant, GrantError> {
        let matching: Vec<_> = self
            .grants
            .iter()
            .filter(|grant| grant.permissions.contains(permission))
            .collect();
        if matching.is_empty() {
            return Ok(ReadGrant::deny_all());
        }
        let caller = Caller::in_dataset(scope, identity.user_id());
        let cx = ReadGrant::eval_context(&caller);
        let mut disjuncts = Vec::with_capacity(matching.len());
        let mut all_have_pushdown = true;
        let mut all_exact = true;
        let mut filters = Vec::with_capacity(matching.len());

        for grant in matching {
            let request = probe_scan(&grant.scan, &cx, &grant.filter)?;
            if request.residual == Residual::None
                && request.constraints.iter().all(Constraint::is_always_true)
            {
                return Ok(ReadGrant::allow_all());
            }
            if request.constraints.iter().any(Constraint::is_always_false) {
                continue;
            }
            if request.constraints.is_empty() {
                all_have_pushdown = false;
                all_exact = false;
            } else {
                disjuncts.push(conjunction(request.constraints));
                all_exact &= request.residual == Residual::None;
            }
            filters.push((grant.filter.clone(), Arc::clone(&grant.expr)));
        }

        if filters.is_empty() {
            return Ok(ReadGrant::deny_all());
        }
        let pushdown = if all_have_pushdown {
            disjunction(disjuncts)
        } else {
            None
        };
        Ok(ReadGrant::from_compiled(
            pushdown, all_exact, filters, caller,
        ))
    }

    /// The `/acl` rows representing this role's grants, in Sanity's order.
    pub fn acl_rows(&self) -> Vec<Grant> {
        self.grants
            .iter()
            .map(|grant| Grant {
                filter: grant.filter.clone(),
                permissions: grant.permissions.iter().collect(),
            })
            .collect()
    }
}

fn conjunction(mut parts: Vec<Constraint>) -> Constraint {
    if parts.len() == 1
        && let Some(single) = parts.pop()
    {
        return single;
    }
    Constraint::And(parts)
}

fn disjunction(mut parts: Vec<Constraint>) -> Option<Constraint> {
    match parts.len() {
        0 => None,
        1 => parts.pop(),
        _ => Some(Constraint::Or(parts)),
    }
}

#[cfg(test)]
mod tests {
    use liberty_core::DatasetScope;
    use liberty_groq::Value;
    use liberty_store::ReadGrant;

    use crate::grants::{CompiledGrants, Permission, RoleDefinition, RoleName};
    use crate::identity::Identity;

    #[test]
    fn empty_role_denies_everything_and_produces_deny_all_read_grant() {
        let def = RoleDefinition {
            name: RoleName::new("empty").unwrap(),
            title: "Empty".to_owned(),
            grants: Vec::new(),
        };
        let grants = CompiledGrants::compile(&def).unwrap();
        let anon = Identity::anonymous();
        let scope = DatasetScope {
            project: "p1".parse().unwrap(),
            dataset: "d1".parse().unwrap(),
        };
        assert!(
            !grants
                .allows(Permission::Read, &Value::Null, &anon, &scope)
                .unwrap()
        );
        assert_eq!(
            grants.read_grant(&anon, &scope).unwrap(),
            ReadGrant::deny_all()
        );
        assert!(!grants.read_grant(&anon, &scope).unwrap().is_allow_all());
        assert_eq!(grants.acl_rows(), Vec::new());
    }

    #[test]
    fn dataset_scoped_grants_fold_to_deny_all_and_allow_all() {
        use crate::grants::{GrantSpec, PermissionSet};

        let make = |filters: &[&str]| {
            let def = RoleDefinition {
                name: RoleName::new("scoped").unwrap(),
                title: "Scoped".to_owned(),
                grants: filters
                    .iter()
                    .map(|f| GrantSpec {
                        filter: (*f).to_owned(),
                        permissions: PermissionSet::from_slice(&[Permission::Read]),
                    })
                    .collect(),
            };
            CompiledGrants::compile(&def).unwrap()
        };
        let anon = Identity::anonymous();
        let d1 = DatasetScope {
            project: "p1".parse().unwrap(),
            dataset: "d1".parse().unwrap(),
        };
        let d2 = DatasetScope {
            project: "p1".parse().unwrap(),
            dataset: "d2".parse().unwrap(),
        };

        let g = make(&[r#"sanity::dataset() == "d1""#]);
        assert!(g.read_grant(&anon, &d1).unwrap().is_allow_all());
        assert!(g.read_grant(&anon, &d2).unwrap().is_deny_all());

        // Conjunction with a residual predicate still folds to deny_all on non-matching dataset.
        let g_and = make(&[r#"sanity::dataset() == "d1" && count(tags) > 0"#]);
        assert!(g_and.read_grant(&anon, &d2).unwrap().is_deny_all());
        assert!(!g_and.read_grant(&anon, &d1).unwrap().is_deny_all());

        // Negation of a matching dataset folds to deny_all.
        let g_not = make(&[r#"!(sanity::dataset() == "d1")"#]);
        assert!(g_not.read_grant(&anon, &d1).unwrap().is_deny_all());
        assert!(g_not.read_grant(&anon, &d2).unwrap().is_allow_all());

        // Disjunction of two non-matching datasets folds to deny_all.
        let g_or = make(&[r#"sanity::dataset() == "d1" || sanity::dataset() == "d3""#]);
        assert!(g_or.read_grant(&anon, &d2).unwrap().is_deny_all());
        assert!(g_or.read_grant(&anon, &d1).unwrap().is_allow_all());
    }
}
