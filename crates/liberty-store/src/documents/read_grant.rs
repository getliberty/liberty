//! [`ReadGrant`]: the compiled, pushdown-able read grant consumed by
//! [`ReadAccess`](super::ReadAccess) (M5 Tasks G1 and G2a).
//!
//! `liberty-auth` depends on `liberty-store`, never the reverse, so the
//! read-grant value the store consumes lives here beside [`ReadAccess`](super::ReadAccess).
//! A `ReadGrant` carries both a conservative pushdown [`Constraint`] (which
//! never drops a document the evaluator allows) and the compiled GROQ filter
//! queries bound to the caller's `$identity` / `identity()`.

use std::hash::{Hash, Hasher};
use std::sync::{Arc, OnceLock};

use liberty_core::{ANONYMOUS_IDENTITY, Limits};
use liberty_groq::{
    Caller, Constraint, DateTime, EvalContext, MemorySource, Params, Query, Value, evaluate_at,
};

/// Compiled read-grant state shared across cheap `O(1)` clones.
#[derive(Debug)]
struct FilteredReadGrant {
    /// Conservative pushdown constraint (`None` means no pushdown narrowing:
    /// every document is a candidate and must be checked by the evaluator).
    pushdown: Option<Constraint>,
    /// Whether `pushdown` is exact (`pushdown.matches(doc)` equals evaluating
    /// every filter in `filters`).
    exact: bool,
    /// Paired `(canonical source text, compiled single-document query)` entries
    /// (`evaluate_at` with `caller` bound to `$identity`, `identity()`,
    /// `sanity::projectId()` and `sanity::dataset()`). Non-empty.
    filters: Vec<(String, Arc<Query>)>,
    /// Caller identity and dataset scope bound during evaluation (`identity: None`
    /// binds to [`ANONYMOUS_IDENTITY`]).
    caller: Caller,
}

/// Typed read-grant decision.
#[derive(Debug, Clone)]
enum ReadGrantKind {
    /// Every document is readable.
    AllowAll,
    /// No document is readable (fail-closed default).
    DenyAll,
    /// Restricted by one or more compiled GROQ grant filters.
    Filtered(Arc<FilteredReadGrant>),
}

/// A compiled, pushdown-able read grant that restricts which documents a
/// caller may read. Cheap to clone (`O(1)` via [`Arc`]).
#[derive(Debug, Clone)]
pub struct ReadGrant {
    kind: ReadGrantKind,
}

const _: () = {
    const fn send_sync<T: Send + Sync>() {}
    send_sync::<ReadGrant>();
};

impl PartialEq for ReadGrant {
    fn eq(&self, other: &Self) -> bool {
        match (&self.kind, &other.kind) {
            (ReadGrantKind::AllowAll, ReadGrantKind::AllowAll)
            | (ReadGrantKind::DenyAll, ReadGrantKind::DenyAll) => true,
            (ReadGrantKind::Filtered(left), ReadGrantKind::Filtered(right)) => {
                Arc::ptr_eq(left, right)
                    || (left.caller == right.caller
                        && left.filters.len() == right.filters.len()
                        && left
                            .filters
                            .iter()
                            .zip(&right.filters)
                            .all(|((l, _), (r, _))| l == r))
            }
            _ => false,
        }
    }
}

impl Eq for ReadGrant {}

impl Hash for ReadGrant {
    fn hash<H: Hasher>(&self, state: &mut H) {
        match &self.kind {
            ReadGrantKind::AllowAll => 0u8.hash(state),
            ReadGrantKind::DenyAll => 1u8.hash(state),
            ReadGrantKind::Filtered(filtered) => {
                2u8.hash(state);
                filtered.caller.hash(state);
                filtered.filters.len().hash(state);
                for (source, _) in &filtered.filters {
                    source.hash(state);
                }
            }
        }
    }
}

impl ReadGrant {
    /// A grant that permits reading every document.
    pub fn allow_all() -> Self {
        Self {
            kind: ReadGrantKind::AllowAll,
        }
    }

    /// A grant that denies reading every document (fail-closed).
    pub fn deny_all() -> Self {
        Self {
            kind: ReadGrantKind::DenyAll,
        }
    }

    /// Builds a read grant from pre-compiled `(source, query)` GROQ grant
    /// filter pairs bound to `caller`, together with their conservative
    /// pushdown [`Constraint`]. Normalizes empty/always-false to
    /// [`ReadGrant::deny_all`] and exact unconstrained to
    /// [`ReadGrant::allow_all`].
    pub fn from_compiled(
        pushdown: Option<Constraint>,
        exact: bool,
        filters: Vec<(String, Arc<Query>)>,
        caller: Caller,
    ) -> Self {
        if filters.is_empty()
            || (exact && pushdown.as_ref().is_some_and(Constraint::is_always_false))
        {
            return Self::deny_all();
        }
        if exact && pushdown.is_none() {
            return Self::allow_all();
        }
        Self {
            kind: ReadGrantKind::Filtered(Arc::new(FilteredReadGrant {
                pushdown,
                exact,
                filters,
                caller,
            })),
        }
    }

    /// The one builder's (`EvalContext::bound`) context for grant filters:
    /// `$identity` and `identity()` are `caller.identity`, or
    /// [`ANONYMOUS_IDENTITY`] when anonymous, never `null`, so
    /// `author._ref == $identity` never matches a missing or `null` author;
    /// `sanity::projectId()` and `sanity::dataset()` read `caller.sanity`.
    /// The clock is never read (`CompiledGrants::compile` refuses `now()`;
    /// decision `2026-12-18-one-evaluation-context`). Human review: auth.
    pub fn eval_context(caller: &Caller) -> EvalContext {
        let bound = caller.identity.as_deref().unwrap_or(ANONYMOUS_IDENTITY);
        let params = Params::from_iter([("identity".to_owned(), bound.into())]);
        let grant_caller = Caller {
            identity: Some(bound.into()),
            sanity: caller.sanity.clone(),
        };
        EvalContext::bound(
            &grant_caller,
            params,
            Limits::DEFAULT.query,
            DateTime::EPOCH,
        )
    }

    /// Whether this grant permits every document without a filter.
    pub fn is_allow_all(&self) -> bool {
        matches!(self.kind, ReadGrantKind::AllowAll)
    }

    /// Whether this grant denies every document.
    pub fn is_deny_all(&self) -> bool {
        matches!(self.kind, ReadGrantKind::DenyAll)
    }

    /// Conservative pushdown [`Constraint`] implied by this read grant, or
    /// `None` when every document is a candidate (sound superset of
    /// [`allows_doc`](Self::allows_doc)).
    pub fn pushdown_constraint(&self) -> Option<&Constraint> {
        match &self.kind {
            ReadGrantKind::AllowAll => None,
            ReadGrantKind::DenyAll => Some(always_false_constraint()),
            ReadGrantKind::Filtered(filtered) => filtered.pushdown.as_ref(),
        }
    }

    /// Whether [`pushdown_constraint`](Self::pushdown_constraint) is exact
    /// (every document accepted by pushdown is allowed without running the
    /// residual GROQ evaluator).
    pub fn is_pushdown_exact(&self) -> bool {
        match &self.kind {
            ReadGrantKind::AllowAll | ReadGrantKind::DenyAll => true,
            ReadGrantKind::Filtered(filtered) => filtered.exact,
        }
    }

    /// Evaluates `predicate` against this grant's pushdown constraint,
    /// returning `true` for `AllowAll` or an unconstrained filter and `false`
    /// for `DenyAll`.
    fn check_pushdown(&self, predicate: impl FnOnce(&Constraint) -> bool) -> bool {
        match &self.kind {
            ReadGrantKind::AllowAll => true,
            ReadGrantKind::DenyAll => false,
            ReadGrantKind::Filtered(filtered) => filtered.pushdown.as_ref().is_none_or(predicate),
        }
    }

    /// Whether `doc` passes the conservative pushdown constraint.
    pub fn matches_pushdown(&self, doc: &Value) -> bool {
        self.check_pushdown(|constraint| constraint.matches(doc))
    }

    /// Sound ID-only pre-filter: returns `false` only when `id` alone proves
    /// no document with that id can ever satisfy this grant.
    pub(crate) fn may_allow_id(&self, id: &str) -> bool {
        self.check_pushdown(|constraint| constraint_may_allow_id(constraint, id))
    }

    /// Sound type-only pre-filter: `false` only when `_type == type_name`
    /// alone proves no document can satisfy this grant (a refusal before
    /// the rest of the document exists). O(size of the constraint).
    pub fn may_allow_type(&self, type_name: &str) -> bool {
        self.check_pushdown(|constraint| constraint.may_match_type(type_name))
    }

    /// Whether this grant allows reading `doc` according to the compiled GROQ
    /// evaluator oracle.
    ///
    /// Fast path: rejects in `O(constraint)` when pushdown rejects, and accepts
    /// immediately when pushdown is exact. Otherwise evaluates each compiled
    /// filter in order until one evaluates to `true`.
    pub fn allows_doc(&self, doc: &Value) -> Result<bool, liberty_groq::Error> {
        let ReadGrantKind::Filtered(filtered) = &self.kind else {
            return Ok(self.is_allow_all());
        };
        if !self.matches_pushdown(doc) {
            return Ok(false);
        }
        if filtered.exact {
            return Ok(true);
        }
        let cx = Self::eval_context(&filtered.caller);
        let source = MemorySource::default();
        for (_, query) in &filtered.filters {
            if evaluate_at(query, &source, &cx, doc)? == Value::Bool(true) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Filter source texts held by a filtered read grant (empty for
    /// [`AllowAll`](Self::allow_all) and [`DenyAll`](Self::deny_all)).
    pub fn filter_sources(&self) -> impl Iterator<Item = &str> {
        let slice = match &self.kind {
            ReadGrantKind::AllowAll | ReadGrantKind::DenyAll => &[][..],
            ReadGrantKind::Filtered(filtered) => filtered.filters.as_slice(),
        };
        slice.iter().map(|(source, _)| source.as_str())
    }
}

fn always_false_constraint() -> &'static Constraint {
    static FALSE: OnceLock<Constraint> = OnceLock::new();
    FALSE.get_or_init(|| Constraint::Or(Vec::new()))
}

/// Conservative ID-only check against a pushdown [`Constraint`]. Returns
/// `false` only when `id` definitely violates the constraint regardless of
/// all other document fields.
fn constraint_may_allow_id(constraint: &Constraint, id: &str) -> bool {
    match constraint {
        Constraint::IdIn(ids) => ids.iter().any(|candidate| candidate.as_ref() == id),
        Constraint::IdMatches(pattern) => pattern.matches(id),
        Constraint::And(parts) => parts.iter().all(|part| constraint_may_allow_id(part, id)),
        Constraint::Or(parts) => parts.iter().any(|part| constraint_may_allow_id(part, id)),
        Constraint::TypeIn(_)
        | Constraint::Defined(_)
        | Constraint::Compare { .. }
        | Constraint::Not(_) => true,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use liberty_core::{ANONYMOUS_IDENTITY, DatasetScope};
    use liberty_groq::{
        AttrPath, Caller, CompareOp, Constraint, Key, MemorySource, PathPattern, Scalar, Value,
        evaluate_at, parse,
    };
    use serde_json::json;

    use super::ReadGrant;

    fn scope(project: &str, dataset: &str) -> DatasetScope {
        DatasetScope {
            project: project.parse().unwrap(),
            dataset: dataset.parse().unwrap(),
        }
    }

    #[test]
    fn allow_all_and_deny_all_are_distinct_typed_outcomes() {
        assert!(ReadGrant::allow_all().is_allow_all());
        assert!(!ReadGrant::allow_all().is_deny_all());
        assert!(ReadGrant::allow_all().pushdown_constraint().is_none());
        assert!(ReadGrant::allow_all().is_pushdown_exact());
        assert!(ReadGrant::allow_all().allows_doc(&Value::Null).unwrap());

        assert!(!ReadGrant::deny_all().is_allow_all());
        assert!(ReadGrant::deny_all().is_deny_all());
        assert!(ReadGrant::deny_all().pushdown_constraint().is_some());
        assert!(ReadGrant::deny_all().is_pushdown_exact());
        assert!(!ReadGrant::deny_all().allows_doc(&Value::Null).unwrap());
    }

    #[test]
    fn exact_empty_or_normalizes_to_deny_all() {
        let query = Arc::new(parse("false").unwrap());
        let grant = ReadGrant::from_compiled(
            Some(Constraint::Or(Vec::new())),
            true,
            vec![("false".to_owned(), query)],
            Caller::default(),
        );
        assert_eq!(grant, ReadGrant::deny_all());
        assert!(grant.is_deny_all());
        assert!(!grant.allows_doc(&Value::Null).unwrap());
    }

    #[test]
    fn may_allow_type_refutes_only_a_type_the_grant_names_out() {
        let names =
            |types: &[&str]| Constraint::TypeIn(types.iter().map(|t| Arc::from(*t)).collect());
        let grant = |constraint| {
            let query = Arc::new(parse("_type == \"article\"").unwrap());
            ReadGrant::from_compiled(
                Some(constraint),
                true,
                vec![("f".to_owned(), query)],
                Caller::default(),
            )
        };
        let article = grant(names(&["article"]));
        assert!(article.may_allow_type("article"));
        assert!(!article.may_allow_type("sanity.imageAsset"));
        let either = grant(Constraint::Or(vec![names(&["article"]), names(&["note"])]));
        assert!(either.may_allow_type("note"));
        let equal = grant(Constraint::Compare {
            path: AttrPath::new(vec![Key::from("_type")]),
            op: CompareOp::Eq,
            value: Scalar::String(Arc::from("article")),
        });
        assert!(!equal.may_allow_type("sanity.fileAsset"));
        let open = grant(Constraint::IdMatches(Arc::new(PathPattern::new(
            "image-**",
        ))));
        assert!(open.may_allow_type("sanity.imageAsset"));
        assert!(ReadGrant::allow_all().may_allow_type("sanity.imageAsset"));
        assert!(!ReadGrant::deny_all().may_allow_type("sanity.imageAsset"));
    }

    #[test]
    fn eval_context_binds_anonymous_to_sentinel_not_null() {
        let cx = ReadGrant::eval_context(&Caller::default());
        assert_eq!(cx.params.get("identity"), Some(&json!(ANONYMOUS_IDENTITY)));
        assert_eq!(cx.identity.as_deref(), Some(ANONYMOUS_IDENTITY));

        let query = parse("author._ref == $identity || reviewer == identity()").unwrap();
        let doc = Value::from(json!({"_id": "p1", "author": {"_ref": null}}));
        let result = evaluate_at(&query, &MemorySource::default(), &cx, &doc).unwrap();
        assert_eq!(result, Value::Bool(false));
    }

    #[test]
    fn filtered_grant_binds_dataset_scope_and_distinguishes_scopes_in_eq_and_hash() {
        let filter = r#"sanity::projectId() == "p1" && sanity::dataset() == "staging""#;
        let query = Arc::new(parse(filter).unwrap());
        let staging = ReadGrant::from_compiled(
            None,
            false,
            vec![(filter.to_owned(), Arc::clone(&query))],
            Caller::in_dataset(&scope("p1", "staging"), Some("u1")),
        );
        let production = ReadGrant::from_compiled(
            None,
            false,
            vec![(filter.to_owned(), query)],
            Caller::in_dataset(&scope("p1", "production"), Some("u1")),
        );
        let doc = Value::from(json!({"_id": "a", "_type": "post"}));
        assert!(staging.allows_doc(&doc).unwrap());
        assert!(!production.allows_doc(&doc).unwrap());
        assert_ne!(staging, production);
        let mut set = std::collections::HashSet::new();
        set.insert(staging);
        assert!(!set.contains(&production));
    }

    #[test]
    fn filtered_grant_checks_pushdown_and_evaluator() {
        let query = Arc::new(parse(r#"_id in path("drafts.**")"#).unwrap());
        let constraint = Constraint::IdMatches(Arc::new(PathPattern::new("drafts.**")));
        let u1 = Caller {
            identity: Some(Arc::from("u1")),
            sanity: None,
        };
        let u2 = Caller {
            identity: Some(Arc::from("u2")),
            sanity: None,
        };
        let grant = ReadGrant::from_compiled(
            Some(constraint),
            true,
            vec![(r#"_id in path("drafts.**")"#.to_owned(), query)],
            u1.clone(),
        );
        let draft = Value::from(json!({"_id": "drafts.p1", "_type": "post"}));
        let published = Value::from(json!({"_id": "p1", "_type": "post"}));
        assert!(grant.matches_pushdown(&draft));
        assert!(grant.allows_doc(&draft).unwrap());
        assert!(!grant.matches_pushdown(&published));
        assert!(!grant.allows_doc(&published).unwrap());
        assert_eq!(
            grant.filter_sources().collect::<Vec<_>>(),
            vec![r#"_id in path("drafts.**")"#]
        );
        assert_eq!(grant.clone(), grant);

        let same = ReadGrant::from_compiled(
            Some(Constraint::IdMatches(Arc::new(PathPattern::new(
                "drafts.**",
            )))),
            true,
            vec![(
                r#"_id in path("drafts.**")"#.to_owned(),
                Arc::new(parse(r#"_id in path("drafts.**")"#).unwrap()),
            )],
            u1,
        );
        let other_identity = ReadGrant::from_compiled(
            Some(Constraint::IdMatches(Arc::new(PathPattern::new(
                "drafts.**",
            )))),
            true,
            vec![(
                r#"_id in path("drafts.**")"#.to_owned(),
                Arc::new(parse(r#"_id in path("drafts.**")"#).unwrap()),
            )],
            u2,
        );
        assert_eq!(grant, same);
        assert_ne!(grant, other_identity);
        let mut set = std::collections::HashSet::new();
        set.insert(grant);
        assert!(set.contains(&same));
        assert!(!set.contains(&other_identity));
        assert!(!set.contains(&ReadGrant::allow_all()));
        assert!(!set.contains(&ReadGrant::deny_all()));
    }
}
