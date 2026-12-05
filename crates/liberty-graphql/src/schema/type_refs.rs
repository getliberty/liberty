//! Type references of a specification as GraphQL types: the names a
//! specification declares, scalars through the one table, list and
//! non-null wrapping from `kind`, `children` and `isNullable`. Each refusal
//! names its place (`Type.field`).

use std::collections::BTreeSet;

use apollo_compiler::Name;
use apollo_compiler::ast::Type;
use foldhash::HashSet;

use super::scalars::{self, scalar};
use crate::error::SpecError;
use crate::spec::model::{FieldDef, FieldKind, ListChildren, SpecModel, TypeDef, TypeRef};

/// Resolves type references against the types a specification declares,
/// and collects the custom scalars they use.
pub(super) struct TypeNames<'s> {
    declared: HashSet<&'s str>,
    /// Custom scalars referenced so far, each to be declared once.
    pub custom_scalars: BTreeSet<&'static str>,
}

impl<'s> TypeNames<'s> {
    pub(super) fn new(spec: &'s SpecModel) -> Self {
        let declared = spec.types.iter().filter_map(TypeDef::name);
        let interfaces = spec.interfaces.iter().map(|i| i.name.as_str());
        Self {
            declared: declared.chain(interfaces).collect(),
            custom_scalars: BTreeSet::new(),
        }
    }

    /// A field's type: `JSON` for a `<field>Raw` alias (whatever its
    /// `kind`), a list from `children`, else its named type.
    pub(super) fn field_type(&mut self, field: &FieldDef, path: &str) -> Result<Type, SpecError> {
        let nullable = field.is_nullable != Some(false);
        if field.is_raw_alias {
            return Ok(wrap(self.named(scalars::JSON, path)?, nullable));
        }
        match field.kind {
            Some(FieldKind::List) => {
                let children = field
                    .children
                    .as_ref()
                    .ok_or_else(|| SpecError::invalid(path, "a list field has no `children`"))?;
                Ok(list(self.item(children, path)?, nullable))
            }
            None => {
                let ty = field
                    .ty
                    .as_deref()
                    .ok_or_else(|| SpecError::invalid(path, "the field has no `type`"))?;
                Ok(wrap(self.named(ty, path)?, nullable))
            }
        }
    }

    /// A query's or argument's type.
    pub(super) fn type_ref(
        &mut self,
        ty: &TypeRef,
        is_nullable: Option<bool>,
        path: &str,
    ) -> Result<Type, SpecError> {
        match ty {
            TypeRef::Named(named) => Ok(wrap(self.named(named, path)?, is_nullable != Some(false))),
            TypeRef::List(def) => Ok(list(
                self.item(&def.children, path)?,
                def.is_nullable != Some(false),
            )),
        }
    }

    fn item(&mut self, children: &ListChildren, path: &str) -> Result<Type, SpecError> {
        let item = children
            .ty
            .as_deref()
            .ok_or_else(|| SpecError::invalid(path, "a list's `children` has no `type`"))?;
        Ok(wrap(
            self.named(item, path)?,
            children.is_nullable != Some(false),
        ))
    }

    /// The GraphQL name of a type reference: a scalar through the one
    /// table, else a type the specification declares.
    pub(super) fn named(&mut self, spec_name: &str, path: &str) -> Result<Name, SpecError> {
        if let Some(scalar) = scalar(spec_name) {
            if !scalar.built_in {
                self.custom_scalars.insert(scalar.graphql);
            }
            return Ok(Name::new_unchecked(scalar.graphql));
        }
        if !self.declared.contains(spec_name) {
            return Err(SpecError::invalid(
                path,
                format!("type `{spec_name}` is not defined"),
            ));
        }
        name(spec_name, path)
    }
}

impl TypeDef {
    fn name(&self) -> Option<&str> {
        match self {
            Self::Object(def) | Self::Interface(def) => Some(&def.name),
            Self::Union(def) => Some(&def.name),
            Self::Enum(def) => Some(&def.name),
            Self::InputObject(def) => Some(&def.name),
            Self::List(_) => None,
        }
    }
}

/// `text` as a GraphQL name, or a refusal naming `path`.
pub(super) fn name(text: &str, path: &str) -> Result<Name, SpecError> {
    Name::new(text)
        .map_err(|e| SpecError::invalid(path, format!("`{text}` is not a GraphQL name: {e}")))
}

fn wrap(named: Name, nullable: bool) -> Type {
    if nullable {
        Type::Named(named)
    } else {
        Type::NonNullNamed(named)
    }
}

fn list(item: Type, nullable: bool) -> Type {
    let list = Type::List(Box::new(item));
    if nullable { list } else { list.non_null() }
}
