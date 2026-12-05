//! [`ExecutableSchema`]: a deploy specification as a validated GraphQL
//! schema plus the compile facts of its fields, built once per deployed
//! revision.

use apollo_compiler::collections::HashMap as ApolloHashMap;
use apollo_compiler::schema::Implementers;
use apollo_compiler::validation::Valid;
use apollo_compiler::{Name, Schema};

use super::definitions::document;
use super::index::SchemaIndex;
use crate::error::SpecError;
use crate::spec::model::SpecModel;
use crate::spec::{ApiSpec, SchemaRevision};

/// A deploy specification ready to serve: the validated GraphQL schema
/// (validation, introspection and the schema diff run on it) and the facts
/// the compiler reads.
#[derive(Debug)]
pub struct ExecutableSchema {
    revision: SchemaRevision,
    schema: Valid<Schema>,
    implementers: ApolloHashMap<Name, Implementers>,
    index: SchemaIndex,
}

impl ExecutableSchema {
    /// Builds the schema `spec` describes. A specification that names an
    /// undefined type, repeats a field, or breaks another GraphQL schema
    /// rule is [`SpecError::Invalid`]; a query filter that is not a gen3
    /// form is [`SpecError::UnsupportedFilter`].
    pub fn build(spec: &ApiSpec) -> Result<Self, SpecError> {
        let schema = validated_schema(&spec.model)?;
        let implementers = schema.implementers_map();
        let index = SchemaIndex::build(&spec.model)?;
        Ok(Self {
            revision: spec.revision(),
            schema,
            implementers,
            index,
        })
    }

    /// The revision of the specification this schema was built from.
    pub fn revision(&self) -> SchemaRevision {
        self.revision
    }

    /// The validated GraphQL schema.
    pub(crate) fn schema(&self) -> &Schema {
        &self.schema
    }

    /// The validated GraphQL schema wrapper required by apollo-compiler.
    pub(crate) fn valid_schema(&self) -> &Valid<Schema> {
        &self.schema
    }

    /// Precomputed interface → implementers map (for introspection and compilation).
    pub(crate) fn implementers(&self) -> &ApolloHashMap<Name, Implementers> {
        &self.implementers
    }

    /// Precomputed specification facts for the compiler.
    pub(crate) fn index(&self) -> &SchemaIndex {
        &self.index
    }
}

/// The GraphQL schema of `spec`, validated by apollo-compiler.
pub(super) fn validated_schema(spec: &SpecModel) -> Result<Valid<Schema>, SpecError> {
    let document = document(spec)?;
    Schema::builder()
        .add_ast(&document)
        .build()
        .and_then(Schema::validate)
        .map_err(|with_errors| {
            let problems: Vec<String> = with_errors
                .errors
                .iter()
                .map(|diagnostic| diagnostic.to_json().message)
                .collect();
            SpecError::invalid_schema(problems.into_iter())
        })
}
