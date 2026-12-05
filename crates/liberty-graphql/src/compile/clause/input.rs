//! One level of a nested input argument (`where`, `sort`): the depth bound,
//! and what the schema says about each field (its input type, the document
//! attribute it reads, whether it goes through a reference).

use apollo_compiler::Node;
use apollo_compiler::schema::InputObjectType;
use liberty_core::GraphqlLimits;

use crate::compile::limit::Limit;
use crate::error::CompileError;
use crate::schema::{ExecutableSchema, InputFields};

/// The argument an input object belongs to; errors name it.
#[derive(Debug, Clone, Copy, strum::IntoStaticStr)]
#[strum(serialize_all = "lowercase")]
pub(super) enum InputArg {
    /// `where`: filter input objects.
    Where,
    /// `sort`: sorting input objects.
    Sort,
}

impl InputArg {
    fn name(self) -> &'static str {
        self.into()
    }

    const fn noun(self) -> &'static str {
        match self {
            Self::Where => "filter",
            Self::Sort => "sorting",
        }
    }
}

/// The fields of one input object type, entered at one depth of an
/// argument. Each lookup is one hash probe.
pub(super) struct InputLevel<'a> {
    type_name: &'a str,
    arg: InputArg,
    field_name: &'a str,
    def: Option<&'a Node<InputObjectType>>,
    facts: Option<&'a InputFields>,
}

/// What one field of an input object reads.
pub(super) struct InputField<'a> {
    /// The document attribute.
    pub(super) source: &'a str,
    /// Whether it reads the referenced document (`->`).
    pub(super) reference: bool,
}

impl<'a> InputLevel<'a> {
    /// `type_name` at `depth` of `arg` on the root field `field_name`; a
    /// depth past `limits.max_depth` is an error.
    pub(super) fn enter(
        schema: &'a ExecutableSchema,
        limits: &GraphqlLimits,
        field_name: &'a str,
        arg: InputArg,
        type_name: &'a str,
        depth: usize,
    ) -> Result<Self, CompileError> {
        Limit::Depth.check(depth, limits.max_depth)?;
        Ok(Self {
            type_name,
            arg,
            field_name,
            def: schema.schema().get_input_object(type_name),
            facts: schema.index().input_fields.get(type_name),
        })
    }

    /// What `key` reads; a field the index does not know reads itself.
    pub(super) fn field<'k>(&self, key: &'k str) -> InputField<'k>
    where
        'a: 'k,
    {
        let facts = self.facts.and_then(|fields| fields.get(key));
        InputField {
            source: facts.map_or(key, |f| f.source.as_ref()),
            reference: facts.is_some_and(|f| f.reference),
        }
    }

    /// The input type of field `key`; an unknown field is an argument error.
    pub(super) fn child_type(&self, key: &str) -> Result<&'a str, CompileError> {
        self.def
            .and_then(|def| def.fields.get(key))
            .map(|f| f.ty.inner_named_type().as_str())
            .ok_or_else(|| {
                let msg = format!(
                    "unknown {} field `{}.{key}`",
                    self.arg.noun(),
                    self.type_name
                );
                CompileError::invalid_arg(self.field_name, self.arg.name(), msg)
            })
    }
}
