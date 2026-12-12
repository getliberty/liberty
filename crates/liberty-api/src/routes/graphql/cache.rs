//! Bounded compile-once / run-many caches for deployed GraphQL schemas and
//! validated operation documents, plus `query_slots`-gated `spawn_blocking`
//! execution for all GraphQL CPU work.
//!
//! Tenant isolation: every cache key starts with `(ProjectId, DatasetName,
//! GraphqlTag)` (never `SchemaRevision` alone, per `liberty_graphql`'s
//! `SchemaRevision` invariant), and schema hits verify the stored specification
//! text verbatim so a redeploy immediately replaces the cached schema.

use std::fmt;
use std::sync::Arc;

use liberty_core::{DatasetName, DatasetScope, GraphqlLimits, GraphqlTag, ProjectId};
use liberty_graphql::{
    ApiSpec, CompileError, CompiledQuery, ExecutableSchema, OperationDocument, SchemaRevision,
    SpecError, Variables, compile,
};
use quick_cache::Equivalent;
use quick_cache::sync::Cache;

use crate::admission::RequestBudget;
use crate::error::ApiError;

/// Maximum number of compiled schemas retained per server instance.
const SCHEMA_CACHE_CAPACITY: usize = 256;

/// Maximum number of parsed/validated operation documents retained per instance.
const OPERATION_CACHE_CAPACITY: usize = 512;

/// Queries larger than this are still executed, just not retained in the
/// operation cache.
const MAX_CACHED_QUERY_BYTES: usize = 16 * 1024;

type ApiKey = (ProjectId, DatasetName, GraphqlTag);
type OperationKey = (ProjectId, DatasetName, GraphqlTag, SchemaRevision, Box<str>);

/// Borrowed zero-allocation lookup key for [`ApiKey`].
#[derive(Hash, PartialEq, Eq)]
struct ApiKeyRef<'a>(&'a ProjectId, &'a DatasetName, &'a GraphqlTag);

impl Equivalent<ApiKey> for ApiKeyRef<'_> {
    fn equivalent(&self, key: &ApiKey) -> bool {
        self.0 == &key.0 && self.1 == &key.1 && self.2 == &key.2
    }
}

/// Borrowed zero-allocation lookup key for [`OperationKey`].
#[derive(Hash, PartialEq, Eq)]
struct OperationKeyRef<'a>(
    &'a ProjectId,
    &'a DatasetName,
    &'a GraphqlTag,
    SchemaRevision,
    &'a str,
);

impl Equivalent<OperationKey> for OperationKeyRef<'_> {
    fn equivalent(&self, key: &OperationKey) -> bool {
        self.0 == &key.0
            && self.1 == &key.1
            && self.2 == &key.2
            && self.3 == key.3
            && self.4 == key.4.as_ref()
    }
}

/// Inputs for [`GraphqlSchemaCache::compile_operation`].
pub(super) struct CompileInput {
    pub(super) scope: DatasetScope,
    pub(super) tag: GraphqlTag,
    pub(super) schema: Arc<ExecutableSchema>,
    pub(super) query: String,
    pub(super) operation_name: Option<String>,
    pub(super) variables: Variables,
    pub(super) limits: GraphqlLimits,
}

struct CachedSchema {
    spec_text: Arc<str>,
    schema: Arc<ExecutableSchema>,
}

/// Shared, thread-safe bounded cache of [`ExecutableSchema`]s and validated
/// [`OperationDocument`]s.
#[derive(Clone)]
pub(crate) struct GraphqlSchemaCache {
    schemas: Arc<Cache<ApiKey, Arc<CachedSchema>>>,
    operations: Arc<Cache<OperationKey, Arc<OperationDocument>>>,
}

impl fmt::Debug for GraphqlSchemaCache {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GraphqlSchemaCache")
            .field("schemas", &self.schemas.len())
            .field("operations", &self.operations.len())
            .finish()
    }
}

impl GraphqlSchemaCache {
    /// Creates an empty bounded cache.
    pub(crate) fn new() -> Self {
        Self {
            schemas: Arc::new(Cache::new(SCHEMA_CACHE_CAPACITY)),
            operations: Arc::new(Cache::new(OPERATION_CACHE_CAPACITY)),
        }
    }

    /// Returns the cached [`ExecutableSchema`] for `(scope, tag)` when its
    /// specification text matches `raw_spec`; otherwise builds and caches it
    /// in a `query_slots`-gated `spawn_blocking` task.
    pub(super) async fn get_or_build(
        &self,
        budget: &RequestBudget,
        scope: &DatasetScope,
        tag: &GraphqlTag,
        raw_spec: &str,
        limits: GraphqlLimits,
    ) -> Result<Arc<ExecutableSchema>, ApiError> {
        let lookup = ApiKeyRef(&scope.project, &scope.dataset, tag);
        if let Some(entry) = self.schemas.get(&lookup)
            && entry.spec_text.as_ref() == raw_spec
        {
            return Ok(Arc::clone(&entry.schema));
        }
        let spec_text: Arc<str> = Arc::from(raw_spec);
        let schema = build_schema(budget, Arc::clone(&spec_text), limits)
            .await?
            .map_err(|err| ApiError::internal(format!("stored GraphQL spec invalid: {err}")))?;
        self.schemas.insert(
            api_key(scope, tag),
            Arc::new(CachedSchema {
                spec_text,
                schema: Arc::clone(&schema),
            }),
        );
        Ok(schema)
    }

    /// After a deploy: `deployed` is the management call's answer, `Ok`
    /// only once its transaction committed. Only then does the deployed
    /// schema replace the cached one; a refused or rolled-back deploy
    /// leaves the cache as it was and answers its error.
    pub(super) fn deployed<T>(
        &self,
        scope: &DatasetScope,
        tag: &GraphqlTag,
        spec_text: Arc<str>,
        schema: Arc<ExecutableSchema>,
        deployed: Result<T, ApiError>,
    ) -> Result<T, ApiError> {
        let committed = deployed?;
        self.schemas.insert(
            api_key(scope, tag),
            Arc::new(CachedSchema { spec_text, schema }),
        );
        Ok(committed)
    }

    /// After an undeploy: `undeployed` is the management call's answer,
    /// `Ok` only once the API is gone. Only then is its schema evicted.
    pub(super) fn undeployed<T>(
        &self,
        scope: &DatasetScope,
        tag: &GraphqlTag,
        undeployed: Result<T, ApiError>,
    ) -> Result<T, ApiError> {
        let committed = undeployed?;
        let lookup = ApiKeyRef(&scope.project, &scope.dataset, tag);
        self.schemas.remove(&lookup);
        Ok(committed)
    }

    /// Parses/validates (using the bounded operation cache) and compiles one
    /// GraphQL operation off the async runtime in `spawn_blocking`, gated by
    /// `budget.query_slots`.
    pub(super) async fn compile_operation(
        &self,
        budget: &RequestBudget,
        input: CompileInput,
    ) -> Result<Result<CompiledQuery, CompileError>, ApiError> {
        let operations = Arc::clone(&self.operations);
        run_blocking(budget, move || {
            let doc = cached_or_parse(
                &operations,
                &input.scope,
                &input.tag,
                &input.schema,
                &input.query,
                &input.limits,
            )?;
            compile(
                &input.schema,
                &doc,
                input.operation_name.as_deref(),
                &input.variables,
                &input.limits,
            )
        })
        .await
    }
}

/// Runs `work` on Tokio's blocking pool while holding a `query_slots` permit.
/// The permit is moved into the blocking closure so client disconnects or
/// timeouts never free the slot before the CPU work completes.
pub(super) async fn run_blocking<T: Send + 'static>(
    budget: &RequestBudget,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, ApiError> {
    let permit = budget.query_slots.acquire_for(budget, "query slot").await?;
    let (result, _permit) = tokio::task::spawn_blocking(move || (work(), permit)).await?;
    Ok(result)
}

/// Parses `spec_text` and builds its [`ExecutableSchema`] off the async
/// runtime under a `query_slots` permit.
async fn build_schema(
    budget: &RequestBudget,
    spec_text: Arc<str>,
    limits: GraphqlLimits,
) -> Result<Result<Arc<ExecutableSchema>, SpecError>, ApiError> {
    run_blocking(budget, move || {
        let spec = ApiSpec::parse(&spec_text, &limits)?;
        ExecutableSchema::build(&spec).map(Arc::new)
    })
    .await
}

fn api_key(scope: &DatasetScope, tag: &GraphqlTag) -> ApiKey {
    (scope.project.clone(), scope.dataset.clone(), tag.clone())
}

fn cached_or_parse(
    operations: &Cache<OperationKey, Arc<OperationDocument>>,
    scope: &DatasetScope,
    tag: &GraphqlTag,
    schema: &ExecutableSchema,
    query: &str,
    limits: &GraphqlLimits,
) -> Result<Arc<OperationDocument>, CompileError> {
    if query.len() > limits.max_query_bytes {
        return Err(CompileError::QueryTooLarge {
            bytes: query.len(),
            max: limits.max_query_bytes,
        });
    }
    if query.len() <= MAX_CACHED_QUERY_BYTES {
        let lookup = OperationKeyRef(
            &scope.project,
            &scope.dataset,
            tag,
            schema.revision(),
            query,
        );
        if let Some(doc) = operations.get(&lookup) {
            return Ok(doc);
        }
        let doc = Arc::new(OperationDocument::parse(schema, query, limits)?);
        let owned_key: OperationKey = (
            scope.project.clone(),
            scope.dataset.clone(),
            tag.clone(),
            schema.revision(),
            query.into(),
        );
        operations.insert(owned_key, Arc::clone(&doc));
        return Ok(doc);
    }
    OperationDocument::parse(schema, query, limits).map(Arc::new)
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;
    use std::time::Duration;

    use liberty_core::Limits;
    use tokio::time::Instant;

    use super::*;
    use crate::admission::body_memory::{BodyMemory, BodyPool};
    use crate::admission::result_memory::ResultMemory;

    const BLOG: &str = include_str!("../../../../liberty-graphql/tests/specs/blog.json");

    fn test_budget() -> RequestBudget {
        RequestBudget {
            started: Instant::now(),
            deadline: Instant::now() + Duration::from_secs(5),
            timeout: Duration::from_secs(5),
            query_slots: crate::admission::AdmissionGate::new(
                crate::admission::GateKind::QuerySlot,
                2,
            ),
            store_slots: crate::admission::store_slot::StoreSlots::new(2, usize::MAX),
            result_memory: ResultMemory::new(
                NonZeroUsize::new(2).unwrap(),
                Limits::DEFAULT.query.memory.output,
            ),
            body_memory: BodyMemory::for_request(&BodyPool::unbounded(), None),
            peer: None,
            waiting_gate: crate::admission::WaitingGate::default(),
        }
    }

    fn test_scope() -> (DatasetScope, GraphqlTag) {
        (
            DatasetScope {
                project: "p1".parse().unwrap(),
                dataset: "d1".parse().unwrap(),
            },
            "default".parse().unwrap(),
        )
    }

    #[tokio::test]
    async fn schema_and_operation_caches_hit_via_borrowed_keys() {
        let cache = GraphqlSchemaCache::new();
        let budget = test_budget();
        let (scope, tag) = test_scope();
        let limits = GraphqlLimits::DEFAULT;

        let first = cache
            .get_or_build(&budget, &scope, &tag, BLOG, limits)
            .await
            .unwrap();
        let second = cache
            .get_or_build(&budget, &scope, &tag, BLOG, limits)
            .await
            .unwrap();
        assert!(Arc::ptr_eq(&first, &second));

        // Operation cache hits via borrowed OperationKeyRef without re-inserting.
        let query = "{ allPost { _id } }";
        let compiled = cache
            .compile_operation(
                &budget,
                CompileInput {
                    scope: scope.clone(),
                    tag: tag.clone(),
                    schema: Arc::clone(&first),
                    query: query.to_owned(),
                    operation_name: None,
                    variables: Variables::new(),
                    limits,
                },
            )
            .await
            .unwrap()
            .unwrap();
        assert!(compiled.groq().is_some());
        assert_eq!(cache.operations.len(), 1);
        let lookup = OperationKeyRef(
            &scope.project,
            &scope.dataset,
            &tag,
            first.revision(),
            query,
        );
        assert!(cache.operations.get(&lookup).is_some());

        cache.undeployed(&scope, &tag, Ok(())).unwrap();
        let third = cache
            .get_or_build(&budget, &scope, &tag, BLOG, limits)
            .await
            .unwrap();
        assert!(!Arc::ptr_eq(&first, &third));
    }

    fn blog_schema() -> (Arc<str>, Arc<ExecutableSchema>) {
        let spec = ApiSpec::parse(BLOG, &GraphqlLimits::DEFAULT).unwrap();
        (
            Arc::from(BLOG),
            Arc::new(ExecutableSchema::build(&spec).unwrap()),
        )
    }

    fn cached(cache: &GraphqlSchemaCache, scope: &DatasetScope, tag: &GraphqlTag) -> bool {
        cache
            .schemas
            .get(&ApiKeyRef(&scope.project, &scope.dataset, tag))
            .is_some()
    }

    #[test]
    fn only_a_committed_deploy_enters_the_cache() {
        let cache = GraphqlSchemaCache::new();
        let (scope, tag) = test_scope();
        let (text, schema) = blog_schema();
        let refused: Result<(), ApiError> = Err(ApiError::internal("rolled back"));
        let answer = cache.deployed(
            &scope,
            &tag,
            Arc::clone(&text),
            Arc::clone(&schema),
            refused,
        );
        assert!(answer.is_err(), "a refused deploy answers its error");
        assert!(
            !cached(&cache, &scope, &tag),
            "a rolled-back deploy cached a schema"
        );

        cache
            .deployed(&scope, &tag, text, Arc::clone(&schema), Ok(()))
            .unwrap();
        let entry = cache
            .schemas
            .get(&ApiKeyRef(&scope.project, &scope.dataset, &tag))
            .unwrap();
        assert!(Arc::ptr_eq(&entry.schema, &schema));
    }

    #[test]
    fn only_a_committed_undeploy_evicts() {
        let cache = GraphqlSchemaCache::new();
        let (scope, tag) = test_scope();
        let (text, schema) = blog_schema();
        cache.deployed(&scope, &tag, text, schema, Ok(())).unwrap();
        let refused: Result<(), ApiError> = Err(ApiError::internal("rolled back"));
        assert!(cache.undeployed(&scope, &tag, refused).is_err());
        assert!(
            cached(&cache, &scope, &tag),
            "a rolled-back undeploy evicted"
        );

        cache.undeployed(&scope, &tag, Ok(())).unwrap();
        assert!(!cached(&cache, &scope, &tag));
    }
}
