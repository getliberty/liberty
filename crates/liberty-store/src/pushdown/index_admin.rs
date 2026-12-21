//! Creating, listing and dropping the optional indexes of `documents`
//! ([`DocumentIndex`]).
//!
//! The database is the only record of them: each finished index carries a
//! comment with what it serves, so an index dropped by hand, restored from
//! a dump or half built is never mistaken for one that exists. They are
//! built and dropped `CONCURRENTLY`: reads and writes go on.

use liberty_groq::OrderKey;
use sqlx::{AssertSqlSafe, Connection as _, PgConnection};

use super::indexes::{DocumentIndex, DocumentIndexes};
use super::order::{LONG_SUFFIX, STATISTICS_SUFFIX, index_ddl};
use crate::error::StoreError;
use crate::store::Store;

/// Starts the comment of an index this module finished; its
/// [`DocumentIndex`] follows.
const COMMENT: &str = "liberty index: ";

/// Of the indexed path, how much an index name shows.
const SHOWN: usize = 24;

impl Store {
    /// The optional indexes this database has, ready to be read.
    pub async fn document_indexes(&self) -> Result<Vec<DocumentIndex>, StoreError> {
        let comments = sqlx::query_scalar!(
            r#"SELECT obj_description(i.indexrelid, 'pg_class') AS "comment!"
               FROM pg_index i
               WHERE i.indrelid = 'public.documents'::regclass AND i.indisvalid
                 AND starts_with(obj_description(i.indexrelid, 'pg_class'), $1)
               ORDER BY 1"#,
            COMMENT,
        )
        .fetch_all(&self.pool)
        .await?;
        let indexes = comments.iter().filter_map(|comment| {
            let text = comment.strip_prefix(COMMENT)?;
            text.parse()
                .inspect_err(|error| tracing::warn!(%error, "an index comment is not understood"))
                .ok()
        });
        Ok(indexes.collect())
    }

    /// This store, reading the optional indexes its database has now.
    pub async fn with_existing_indexes(self) -> Result<Self, StoreError> {
        let indexes = self.document_indexes().await?;
        tracing::info!(
            indexes = ?indexes.iter().map(ToString::to_string).collect::<Vec<_>>(),
            "optional document indexes"
        );
        Ok(self.with_indexes(indexes.iter().collect::<DocumentIndexes>()))
    }

    /// Builds `index` without blocking reads or writes; `false` when it
    /// exists already. What an earlier, interrupted build left is replaced.
    pub async fn create_document_index(&self, index: &DocumentIndex) -> Result<bool, StoreError> {
        if self.document_indexes().await?.contains(index) {
            return Ok(false);
        }
        let name = name(index);
        let mut statements = removal(&name);
        statements.extend(definition(&name, index)?);
        statements.push("ANALYZE public.documents".to_owned());
        // Last: the index counts only once everything before it is done.
        statements.push(format!(
            "COMMENT ON INDEX public.{name} IS '{COMMENT}{index}'"
        ));
        self.run_ddl(statements).await?;
        Ok(true)
    }

    /// Drops `index` without blocking reads or writes; `false` when there
    /// is none. Servers that still read it answer the same, slower.
    pub async fn drop_document_index(&self, index: &DocumentIndex) -> Result<bool, StoreError> {
        let existed = self.document_indexes().await?.contains(index);
        self.run_ddl(removal(&name(index))).await?;
        Ok(existed)
    }

    /// Runs `statements` one by one, each its own transaction, on a session
    /// outside the pool: a build may take longer than any statement may.
    async fn run_ddl(&self, statements: Vec<String>) -> Result<(), StoreError> {
        let mut conn: PgConnection = self.pool.acquire().await?.detach();
        sqlx::raw_sql("SET statement_timeout = 0; SET lock_timeout = 0")
            .execute(&mut conn)
            .await?;
        for statement in statements {
            // Built from identifiers `DocumentIndex` validated.
            sqlx::raw_sql(AssertSqlSafe(statement))
                .execute(&mut conn)
                .await?;
        }
        conn.close().await?;
        Ok(())
    }
}

/// The statements that build `index` as `name`.
fn definition(name: &str, index: &DocumentIndex) -> Result<Vec<String>, StoreError> {
    match index {
        DocumentIndex::Attribute(key) => index_ddl(name, key)
            .map(|index| index.statements().to_vec())
            .ok_or(StoreError::Invariant("a parsed index has no definition")),
        DocumentIndex::References => Ok(vec![format!(
            "CREATE INDEX CONCURRENTLY {name} ON public.documents \
             USING gin (liberty_sql.document_refs(dataset_id, body))"
        )]),
    }
}

/// The statements that remove whatever an index named `name` consists of.
fn removal(name: &str) -> Vec<String> {
    vec![
        format!("DROP INDEX CONCURRENTLY IF EXISTS public.{name}"),
        format!("DROP INDEX CONCURRENTLY IF EXISTS public.{name}{LONG_SUFFIX}"),
        format!("DROP STATISTICS IF EXISTS public.{name}{STATISTICS_SUFFIX}"),
    ]
}

/// The one name of `index`: readable, and distinct by a hash (FNV-1a) of
/// what it serves, since a name folds case and is short.
fn name(index: &DocumentIndex) -> String {
    let hash = index
        .to_string()
        .bytes()
        .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        });
    let shown: String = match index {
        DocumentIndex::References => "references".to_owned(),
        DocumentIndex::Attribute(OrderKey { path, .. }) => path
            .keys()
            .iter()
            .flat_map(|key| key.as_str().chars().chain(['_']))
            .map(|c| c.to_ascii_lowercase())
            .take(SHOWN)
            .collect(),
    };
    format!("documents_on_{}_{hash:016x}", shown.trim_end_matches('_'))
}
