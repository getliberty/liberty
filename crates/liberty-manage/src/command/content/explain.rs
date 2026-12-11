//! `groq.explain`: run a read-only GROQ query and inspect its PostgreSQL
//! pushdown plan, execution latency, and compile cache status.
//!
//! Authorization runs in two layers: the management catalog checks tenant
//! scope and `ProjectDatasets/Read`, then the runner resolves live direct
//! project membership (`Authenticated::project_identity`) and delegates to
//! the data-plane query engine (`ProjectReads::explain`), which enforces
//! dataset visibility, custom role document grants, result memory limits, and
//! SEC-9 (`allow_explain`: parameterized SQL only for built-in project
//! administrators).

use std::borrow::Cow;

use futures_util::future::BoxFuture;
use liberty_core::{DatasetName, DatasetScope, ProjectId};
use liberty_store::{Coverage, Fallback};
use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Serialize, Serializer};
use serde_json::{Map, Value};

use crate::error::{Result, ValidationError};
use crate::principal::ProjectIdentity;
use crate::service::Validate;

/// Run a read-only GROQ query and inspect its PostgreSQL pushdown plan,
/// execution latency, and compile cache status.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Explain {
    /// The project.
    pub project: ProjectId,
    /// The dataset to query.
    pub dataset: DatasetName,
    /// GROQ expression to evaluate.
    #[schemars(length(min = 1))]
    pub query: String,
    /// Optional Content Lake perspective (`published`, `drafts`, `raw`, or a
    /// release stack). Defaults to `published`.
    #[serde(default)]
    pub perspective: Option<String>,
    /// Parameter values keyed by name, without the leading `$`.
    #[serde(default)]
    pub params: Map<String, Value>,
}

impl Validate for Explain {
    fn validate(&self) -> std::result::Result<(), ValidationError> {
        if self.query.trim().is_empty() {
            return Err(ValidationError::Field {
                field: "query",
                reason: "must not be empty".to_owned(),
            });
        }
        if let Some(perspective) = &self.perspective
            && let Err(error) = perspective.parse::<liberty_core::Perspective>()
        {
            return Err(ValidationError::Field {
                field: "perspective",
                reason: perspective_reason(&error).to_owned(),
            });
        }
        Ok(())
    }
}

fn perspective_reason(error: &liberty_core::PerspectiveError) -> &'static str {
    use liberty_core::PerspectiveError;
    match error {
        PerspectiveError::EmptyLayer => "must not be empty or contain empty layers",
        PerspectiveError::RawInStack => "raw cannot be combined with other perspectives",
        PerspectiveError::TooManyLayers => "stack has too many layers",
        PerspectiveError::InvalidRelease(_) => {
            "must be published, drafts, raw, or a comma-separated list of valid release ids"
        }
    }
}

macro_rules! store_enum_wrapper {
    ($(#[$meta:meta])* $name:ident ($inner:ty) => [$($variant:path),+ $(,)?]) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub struct $name(pub $inner);

        impl $name {
            /// Exhaustive match guarantees a compile error if a variant is added
            /// to the underlying store enum without updating `JsonSchema`.
            const fn as_str(self) -> &'static str {
                match self.0 {
                    $($variant => $variant.as_str(),)+
                }
            }
        }

        impl From<$inner> for $name {
            fn from(value: $inner) -> Self {
                Self(value)
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
                serializer.serialize_str(self.as_str())
            }
        }

        impl JsonSchema for $name {
            fn schema_name() -> Cow<'static, str> {
                Cow::Borrowed(stringify!($name))
            }

            fn json_schema(_: &mut SchemaGenerator) -> Schema {
                json_schema!({
                    "type": "string",
                    "enum": [$($variant.as_str()),+],
                })
            }
        }
    };
}

store_enum_wrapper!(
    /// Which parts of a GROQ scan request PostgreSQL applied directly, wrapping
    /// [`liberty_store::Coverage`] as the single source of truth.
    ScanCoverage(Coverage) => [
        Coverage::Exact,
        Coverage::FilteredOrdered,
        Coverage::Filtered,
        Coverage::Ordered,
        Coverage::None,
    ]
);

store_enum_wrapper!(
    /// Why a pushed scan fell back to the unpushed PostgreSQL plan, wrapping
    /// [`liberty_store::Fallback`] as the single source of truth.
    ScanFallback(Fallback) => [Fallback::SqlError, Fallback::SelfCheck]
);

/// Pushdown plan summary for one PostgreSQL document scan executed by the query.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExplainScan {
    /// Which parts of the scan request PostgreSQL applied.
    pub coverage: ScanCoverage,
    /// Why the pushed plan fell back to the unpushed plan, if it did.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fallback: Option<ScanFallback>,
    /// Parameterized PostgreSQL statement (`$1, $2` placeholders only, never
    /// bound values). Present for built-in project administrators only (SEC-9).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sql: Option<String>,
}

/// Evaluated GROQ query result paired with execution timing, compile cache
/// status, effective perspective, and per-scan SQL pushdown plans.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExplainResult {
    /// Evaluated GROQ value, bounded by the server's query output memory limit.
    pub result: Value,
    /// Total execution time in microseconds.
    pub elapsed_us: u64,
    /// Whether the compiled GROQ query hit the project's compile cache.
    pub compile_cache_hit: bool,
    /// Canonical effective perspective (`published`, `drafts`, `raw`, or release stack).
    pub perspective: String,
    /// PostgreSQL scans executed while evaluating this query, in order.
    pub scans: Vec<ExplainScan>,
}

/// Data-plane port for `groq.explain`. Implementations consume the single-use
/// [`ProjectIdentity`], enforce dataset visibility and document read grants,
/// and evaluate through the shared `/data/query` engine.
pub trait GroqExplainer: Send + Sync {
    /// Evaluate `request` under `identity` on `scope`, returning the bounded
    /// result and pushdown plan metadata.
    fn explain(
        &self,
        identity: ProjectIdentity,
        scope: DatasetScope,
        request: Explain,
    ) -> BoxFuture<'_, Result<ExplainResult>>;
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn blank_query_is_rejected_by_validate() {
        let cmd = Explain {
            project: "p1".parse().unwrap(),
            dataset: "production".parse().unwrap(),
            query: "   \n\t  ".to_owned(),
            perspective: None,
            params: Map::new(),
        };
        let err = cmd.validate().unwrap_err();
        assert!(matches!(err, ValidationError::Field { field: "query", .. }));
    }

    #[test]
    fn invalid_perspective_reports_perspective_field() {
        for bad in ["", "raw,drafts", "bad.release"] {
            let cmd = Explain {
                project: "p1".parse().unwrap(),
                dataset: "production".parse().unwrap(),
                query: "*".to_owned(),
                perspective: Some(bad.to_owned()),
                params: Map::new(),
            };
            let err = cmd.validate().unwrap_err();
            assert!(
                matches!(
                    err,
                    ValidationError::Field {
                        field: "perspective",
                        ..
                    }
                ),
                "expected field `perspective` for {bad:?}, got {err:?}"
            );
        }
    }

    #[test]
    fn coverage_and_fallback_wrap_store_enums_and_serialize_cleanly() {
        let cases = [
            (Coverage::Exact, "exact"),
            (Coverage::FilteredOrdered, "filtered_ordered"),
            (Coverage::Filtered, "filtered"),
            (Coverage::Ordered, "ordered"),
            (Coverage::None, "none"),
        ];
        for (raw, expected) in cases {
            let mapped = ScanCoverage::from(raw);
            assert_eq!(serde_json::to_value(mapped).unwrap(), json!(expected));
        }
        assert_eq!(
            serde_json::to_value(ScanFallback::from(Fallback::SqlError)).unwrap(),
            json!("sql_error")
        );
        assert_eq!(
            serde_json::to_value(ScanFallback::from(Fallback::SelfCheck)).unwrap(),
            json!("self_check")
        );
    }

    #[test]
    fn explain_result_serializes_in_camel_case_and_omits_absent_scan_fields() {
        let out = ExplainResult {
            result: json!([{"_id": "a"}]),
            elapsed_us: 420,
            compile_cache_hit: true,
            perspective: "published".to_owned(),
            scans: vec![ExplainScan {
                coverage: ScanCoverage(Coverage::Exact),
                fallback: None,
                sql: Some("SELECT d.id, d.body::text FROM documents d WHERE d.type = $1".into()),
            }],
        };
        let json = serde_json::to_value(out).unwrap();
        assert_eq!(json["elapsedUs"], 420);
        assert_eq!(json["compileCacheHit"], true);
        assert_eq!(json["perspective"], "published");
        assert_eq!(json["scans"][0]["coverage"], "exact");
        assert!(json["scans"][0].get("fallback").is_none());
        assert!(json["scans"][0]["sql"].as_str().unwrap().contains("$1"));
    }
}
