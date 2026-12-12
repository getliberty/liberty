//! The authorized dataset query operation shared by direct and compiled GROQ.

use std::sync::{Arc, OnceLock};

use liberty_auth::Identity;
use liberty_core::{AclMode, ApiVersion, Clock as _, DatasetScope, Perspective, QueryLimits};
use liberty_groq::{Caller, DateTime, EvalContext, Mode, Params, QueryCache};
use liberty_store::SystemClock;
use liberty_wire::{Explain, ResultSourceMapMode};

use crate::admission::RequestBudget;
use crate::error::ApiError;
use crate::framework::{GrantLookup, GrantResolver, ResolvedReadAccess};
use crate::routes::data::engine::{
    Compile, Documents, EncodeError, EncodeOutcome, EncodedEval, EvalInput, Evaluated,
    default_encode, unwrap_default_encoded,
};
use crate::routes::data::explain_gate::allow_explain;
use crate::telemetry::TenantProof;

/// A query in the caller's resolved dialect and perspective.
pub(in crate::routes) struct DatasetQuery<'a> {
    pub(in crate::routes) text: &'a str,
    pub(in crate::routes) params: Params,
    pub(in crate::routes) version: ApiVersion,
    pub(in crate::routes) perspective: &'a Perspective,
    pub(in crate::routes) explain: Option<Explain>,
    pub(in crate::routes) source_map: Option<ResultSourceMapMode>,
}

/// A bounded evaluation and the decisions needed for the query envelope.
pub(in crate::routes) struct Answer {
    pub(in crate::routes) evaluated: Evaluated,
    pub(super) proof: TenantProof,
    pub(in crate::routes) explain: bool,
    pub(super) include_result: bool,
    pub(super) acl_mode: Option<AclMode>,
}

/// Shared request environment for [`DatasetQuery`] execution.
pub(in crate::routes) struct QueryEnv<'a> {
    pub(in crate::routes) grants: &'a GrantResolver,
    pub(in crate::routes) scope: &'a DatasetScope,
    pub(in crate::routes) identity: &'a Identity,
    pub(in crate::routes) budget: &'a RequestBudget,
    pub(in crate::routes) limits: QueryLimits,
    pub(in crate::routes) queries: &'a Arc<QueryCache>,
}

impl DatasetQuery<'_> {
    /// Resolve grants once. The engine opens a snapshot only for a query
    /// that reads documents. Constants and parse errors still check the
    /// dataset so an unknown dataset takes precedence. The text is compiled
    /// once per project (`queries`, kept for `scope.project`): grants reach
    /// the source, not the compiled query. A caller who may read nothing
    /// in the dataset compiles for this request only
    /// (`ResolvedReadAccess::compiled_queries`).
    pub(in crate::routes) async fn execute(
        self,
        grants: &GrantResolver,
        scope: &DatasetScope,
        identity: &Identity,
        budget: &RequestBudget,
        limits: QueryLimits,
        queries: &Arc<QueryCache>,
    ) -> Result<Answer, ApiError> {
        let env = QueryEnv {
            grants,
            scope,
            identity,
            budget,
            limits,
            queries,
        };
        let (outcome, proof, explain, include_result, acl_mode) =
            self.run_encoded(env, default_encode).await?;
        let evaluated = unwrap_default_encoded(outcome)?;
        Ok(Answer {
            evaluated,
            proof,
            explain,
            include_result,
            acl_mode,
        })
    }

    /// Runs the authorized query and encodes its [`liberty_groq::Value`]
    /// directly inside the evaluation's `QuerySlot` (`graphql/result-json-roundtrip`).
    pub(in crate::routes) async fn execute_encoded(
        self,
        env: QueryEnv<'_>,
        encode: impl FnOnce(
            &liberty_groq::Value,
            u64,
            Option<&dyn liberty_groq::Deadline>,
        ) -> Result<EncodeOutcome, EncodeError>
        + Send
        + 'static,
    ) -> Result<EncodedEval, ApiError> {
        let (outcome, ..) = self.run_encoded(env, encode).await?;
        Ok(outcome)
    }

    async fn run_encoded(
        self,
        env: QueryEnv<'_>,
        encode: impl FnOnce(
            &liberty_groq::Value,
            u64,
            Option<&dyn liberty_groq::Deadline>,
        ) -> Result<EncodeOutcome, EncodeError>
        + Send
        + 'static,
    ) -> Result<(EncodedEval, TenantProof, bool, bool, Option<AclMode>), ApiError> {
        let explain = allow_explain(self.explain, env.identity);
        let access = ResolvedReadAccess::resolve(
            GrantLookup::BeforeQuery(env.grants, env.budget),
            env.scope,
            env.identity,
        )
        .await?;
        let proof = TenantProof::default();
        let acl_mode = OnceLock::new();
        let documents =
            authorized_documents(&env, self.perspective, explain, &access, &proof, &acl_mode);
        // Even when the plan itself is forbidden, explain=only suppresses
        // the result and its source map.
        let include_result = !matches!(self.explain, Some(Explain::Only));
        let context = eval_context(
            env.scope,
            env.identity,
            self.params,
            self.perspective,
            env.limits,
        )?;
        let compile = Compile {
            cache: access
                .compiled_queries(env.grants, env.scope, env.queries)
                .await?,
            project: &env.scope.project,
            text: self.text,
            mode: Mode::Normal,
            api: self.version,
        };
        let outcome = EvalInput {
            budget: env.budget,
            compile,
            documents,
            context,
        }
        .run_encoded(include_result.then_some(self.source_map).flatten(), encode)
        .await?;
        Ok((
            outcome,
            proof,
            explain.is_some(),
            include_result,
            acl_mode.into_inner(),
        ))
    }
}

fn authorized_documents<'a>(
    env: &'a QueryEnv<'a>,
    perspective: &'a Perspective,
    explain: Option<Explain>,
    access: &'a ResolvedReadAccess,
    proof: &'a TenantProof,
    acl_mode: &'a OnceLock<AclMode>,
) -> Documents<
    impl Future<Output = Result<liberty_store::PgSource, ApiError>> + 'a,
    impl Future<Output = Result<(), ApiError>> + 'a,
> {
    let access_for = move |acl| {
        acl_mode.get_or_init(|| acl);
        proof.read(access.for_acl(acl))
    };
    Documents {
        open: async move {
            let source = env
                .grants
                .store
                .open_source(env.scope, perspective, env.limits.memory, access_for)
                .await?;
            Ok(match explain {
                Some(_) => source.explaining(),
                None => source,
            })
        },
        exists: async move {
            let dataset = env.grants.store.dataset(env.scope).await?;
            access_for(dataset.acl_mode);
            Ok(())
        },
    }
}

/// Bind the caller and dataset once for direct, compiled and comment
/// queries, through the one builder (`EvalContext::bound`).
pub(in crate::routes) fn eval_context(
    scope: &DatasetScope,
    identity: &Identity,
    params: Params,
    perspective: &Perspective,
    limits: QueryLimits,
) -> Result<EvalContext, ApiError> {
    let caller = Caller::in_dataset(scope, identity.user_id());
    Ok(EvalContext {
        perspective: Some(perspective.clone()),
        ..EvalContext::bound(&caller, params, limits, now()?)
    })
}

/// The instant `now()` returns during this evaluation.
fn now() -> Result<DateTime, ApiError> {
    Ok(DateTime::from(SystemClock.timestamp()?))
}
