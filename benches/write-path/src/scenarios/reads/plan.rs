//! A read query bound to its parameters: timed, fetched in full (the id
//! list, in order) for the equality checks, and its plan checked for the
//! index it must use (`EXPLAIN (FORMAT JSON)`, walked as JSON).

use std::time::Instant;

use anyhow::{Result, bail};
use sqlx::{AssertSqlSafe, PgConnection};

use crate::measure::Latency;

/// `sql` with `$1` = dataset and `$2` = `arg` (when given). The first
/// column of each row is the document id.
#[derive(Debug, Clone)]
pub(crate) struct Query {
    pub(crate) sql: String,
    pub(crate) ds: i32,
    pub(crate) arg: Option<String>,
}

impl Query {
    fn bound(
        &self,
        prefix: &str,
    ) -> sqlx::query::QueryScalar<'_, sqlx::Postgres, String, sqlx::postgres::PgArguments> {
        let mut query =
            sqlx::query_scalar::<_, String>(AssertSqlSafe(format!("{prefix}{}", self.sql)))
                .bind(self.ds);
        if let Some(arg) = &self.arg {
            query = query.bind(arg.clone());
        }
        query
    }

    /// Every id the query returns, in its order.
    pub(crate) async fn ids(&self, conn: &mut PgConnection) -> Result<Vec<String>> {
        Ok(self.bound("").fetch_all(&mut *conn).await?)
    }

    /// Runs it once, recording the latency into `h`; the ids.
    pub(crate) async fn once(
        &self,
        conn: &mut PgConnection,
        h: &mut Latency,
    ) -> Result<Vec<String>> {
        let started = Instant::now();
        let ids = self.ids(conn).await?;
        h.record(started.elapsed());
        Ok(ids)
    }

    /// Runs it `n` times; the latency, and the ids of the last run.
    pub(crate) async fn timed(
        &self,
        conn: &mut PgConnection,
        n: u64,
    ) -> Result<(Latency, Vec<String>)> {
        let mut h = Latency::new()?;
        let mut ids = Vec::new();
        for _ in 0..n {
            ids = self.once(conn, &mut h).await?;
        }
        Ok((h, ids))
    }

    /// Fails unless the plan scans `index`.
    pub(crate) async fn require_index(
        &self,
        conn: &mut PgConnection,
        what: &str,
        index: &str,
    ) -> Result<()> {
        let mut query = sqlx::query_scalar::<_, serde_json::Value>(AssertSqlSafe(format!(
            "EXPLAIN (FORMAT JSON) {}",
            self.sql
        )))
        .bind(self.ds);
        if let Some(arg) = &self.arg {
            query = query.bind(arg.clone());
        }
        let plan = query.fetch_one(&mut *conn).await?;
        let mut used = Vec::new();
        index_names(&plan, &mut used);
        if !used.iter().any(|name| name == index) {
            bail!("{what}: the plan does not use {index} (indexes used: {used:?})");
        }
        Ok(())
    }
}

/// Every `"Index Name"` in an `EXPLAIN (FORMAT JSON)` tree.
fn index_names(node: &serde_json::Value, out: &mut Vec<String>) {
    match node {
        serde_json::Value::Object(map) => {
            for (key, value) in map {
                if key == "Index Name"
                    && let Some(name) = value.as_str()
                {
                    out.push(name.to_owned());
                }
                index_names(value, out);
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                index_names(item, out);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::index_names;

    #[test]
    fn finds_index_names_at_any_depth() {
        let plan = serde_json::json!([{"Plan": {"Node Type": "Limit", "Plans": [
            {"Node Type": "Index Scan", "Index Name": "documents_ref_pub"},
            {"Node Type": "Seq Scan"}
        ]}}]);
        let mut used = Vec::new();
        index_names(&plan, &mut used);
        assert_eq!(used, ["documents_ref_pub"]);
    }
}
