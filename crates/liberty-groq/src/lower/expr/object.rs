//! Object literals and projection entries: attribute names (derived when
//! not written), splats, and the GROQ version's rules for null attributes
//! and attribute order.

use super::Lowerer;
use crate::ir::{Node, NodeKind, NullAttribute, ObjectItem};
use crate::lower::bracket;
use crate::syntax::ast::{EntryKind, Expr, ExprKind, ObjectEntry};
use crate::value::Key;
use crate::{Error, GroqVersion, ValidationKind};

impl Lowerer<'_> {
    /// The entries of an object literal or projection. Legacy GROQ
    /// lets attributes win
    /// over splats wherever they are written: splats are applied first.
    pub(crate) fn object(&mut self, entries: &[ObjectEntry]) -> Result<Box<[ObjectItem]>, Error> {
        let mut items = entries
            .iter()
            .map(|entry| self.object_item(entry))
            .collect::<Result<Vec<_>, _>>()?;
        if self.version == GroqVersion::Legacy {
            // Stable: splats keep their order, attributes theirs.
            items.sort_by_key(|item| matches!(item, ObjectItem::Attribute { .. }));
        }
        Ok(items.into())
    }

    /// What an attribute of an object built here does with null.
    fn nulls(&self) -> NullAttribute {
        match self.version {
            GroqVersion::Modern => NullAttribute::Keep,
            GroqVersion::Legacy => NullAttribute::Omit,
        }
    }

    fn object_item(&mut self, entry: &ObjectEntry) -> Result<ObjectItem, Error> {
        Ok(match &entry.kind {
            EntryKind::Implicit(value) => {
                let mut brackets = Vec::new();
                let key = property_key(value, &mut brackets)?;
                for index in brackets {
                    let index = self.expr(index)?;
                    if bracket::depends_on_parameter(&index) {
                        self.param_keys.push((index, entry.span));
                    }
                }
                ObjectItem::Attribute {
                    key,
                    value: self.expr(value)?,
                    nulls: self.nulls(),
                }
            }
            EntryKind::Keyed { key, value, .. } => ObjectItem::Attribute {
                key: Key::from(&**key),
                value: self.expr(value)?,
                nulls: self.nulls(),
            },
            EntryKind::Splat(Some(value)) => ObjectItem::Splat(self.expr(value)?),
            EntryKind::Splat(None) => ObjectItem::Splat(Node::new(NodeKind::This, entry.span)),
            EntryKind::ConditionalSplat { cond, value } => ObjectItem::ConditionalSplat {
                cond: self.expr(cond)?,
                value: self.expr(value)?,
            },
        })
    }
}

/// The attribute name of an object entry without a key: groq-js
/// `extractPropertyKey` (spec `DetermineName`), on the surface AST. Plain
/// attribute access (`a.b`, `a->b`, `a["b"]`) has no derived name.
///
/// Pushes the index of every non-string bracket it looks through onto
/// `brackets`: one that depends on a parameter is only classified at bind.
fn property_key<'e>(expr: &'e Expr, brackets: &mut Vec<&'e Expr>) -> Result<Key, Error> {
    match &expr.kind {
        ExprKind::ThisAttr(name) => Ok(Key::from(&**name)),
        ExprKind::Group(base)
        | ExprKind::PipeCall { base, .. }
        | ExprKind::ArrayTraversal(base)
        | ExprKind::Slice { base, .. }
        | ExprKind::Projection { base, .. }
        | ExprKind::Deref { base, attr: None } => property_key(base, brackets),
        ExprKind::Bracket { base, index } if !matches!(index.kind, ExprKind::Str(_)) => {
            brackets.push(index);
            property_key(base, brackets)
        }
        _ => Err(Error::validation(
            ValidationKind::UnnamedObjectAttribute,
            expr.span,
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::property_key;
    use crate::syntax;
    use crate::syntax::ast::ExprKind;

    fn key(entry: &str) -> Option<String> {
        let program = syntax::testing::parse(&format!("{{{entry}}}")).ok()?;
        let ExprKind::Object(entries) = &program.body.kind else {
            return None;
        };
        let syntax::ast::EntryKind::Implicit(expr) = &entries.first()?.kind else {
            return None;
        };
        property_key(expr, &mut Vec::new())
            .ok()
            .map(|k| k.to_string())
    }

    #[test]
    fn derives_names_like_groq_js() {
        assert_eq!(key("a").as_deref(), Some("a"));
        assert_eq!(key("(a)").as_deref(), Some("a"));
        assert_eq!(key("a[0]").as_deref(), Some("a"));
        assert_eq!(key("a[]").as_deref(), Some("a"));
        assert_eq!(key("a[x > 1]").as_deref(), Some("a"));
        assert_eq!(key("a[0..1]").as_deref(), Some("a"));
        assert_eq!(key("a{b}").as_deref(), Some("a"));
        assert_eq!(key("a->").as_deref(), Some("a"));
        assert_eq!(key("a | order(b)").as_deref(), Some("a"));
        assert_eq!(key("1"), None);
        assert_eq!(key("a.b"), None);
        assert_eq!(key("a[\"b\"]"), None);
    }
}
