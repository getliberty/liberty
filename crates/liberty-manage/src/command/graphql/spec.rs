//! [`Specification`]: a GraphQL deploy specification as `sanity graphql
//! deploy` sends it, built once into its executable schema (or the reason
//! it has none). Building is CPU work bounded by `GraphqlLimits`; a front
//! end that bounds its CPU work builds it there ([`Specification::compile`]:
//! the HTTP API on a query slot), and the commands only read the result.
//! Decoding one from a command's JSON input (MCP) builds it under the
//! default limits, the ones `liberty serve` applies.

use std::fmt;
use std::sync::Arc;

use liberty_core::GraphqlLimits;
use liberty_graphql::{ApiSpec, ExecutableSchema, SpecError};
use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Deserializer};
use serde_json::value::RawValue;

/// A deploy specification and what building it gave.
pub struct Specification {
    raw: Box<RawValue>,
    schema: Result<Arc<ExecutableSchema>, SpecError>,
}

impl Specification {
    /// Parses `raw` and builds its executable schema under `limits`. CPU
    /// work: run it where the front end runs its CPU work.
    pub fn compile(raw: Box<RawValue>, limits: &GraphqlLimits) -> Self {
        let schema = ApiSpec::parse(raw.get(), limits)
            .and_then(|spec| ExecutableSchema::build(&spec))
            .map(Arc::new);
        Self { raw, schema }
    }

    /// The specification as sent.
    pub fn raw(&self) -> &RawValue {
        &self.raw
    }

    /// Its executable schema, or why it cannot be served.
    ///
    /// # Errors
    /// The [`SpecError`] building it gave.
    pub fn schema(&self) -> Result<&Arc<ExecutableSchema>, &SpecError> {
        self.schema.as_ref()
    }
}

impl fmt::Debug for Specification {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Specification")
            .field("bytes", &self.raw.get().len())
            .field("valid", &self.schema.is_ok())
            .finish()
    }
}

impl<'de> Deserialize<'de> for Specification {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        let raw = serde_json::value::to_raw_value(&value).map_err(serde::de::Error::custom)?;
        Ok(Self::compile(raw, &GraphqlLimits::DEFAULT))
    }
}

impl JsonSchema for Specification {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "GraphqlSpecification".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "object",
            "description": "The GeneratedApiSpecification `sanity graphql deploy` sends \
                            (generation `gen3`): its `types`, `queries` and `interfaces`."
        })
    }
}
