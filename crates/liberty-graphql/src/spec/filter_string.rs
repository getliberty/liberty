//! A query's GROQ `filter` string as data: exactly the two forms the CLI's
//! gen3 generator writes (`gen3/generateTypeQueries.ts`), each turned into
//! the `_type` values it selects. The compiler writes its own GROQ over
//! these values as bound parameters, so text from a specification is never
//! spliced into a query (a crafted `x] | order(y)[0` or a trailing comment
//! cannot escape its position).
//!
//! The values are JSON string literals (`JSON.stringify` in the CLI), so
//! they are decoded as JSON. Cost: O(filter length).

use crate::error::{FilterShapeError, bounded};

/// A document `_type` value (`originalName ?? name` of a document type).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct TypeTag(Box<str>);

impl TypeTag {
    pub(crate) fn new(tag: &str) -> Self {
        Self(tag.into())
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

/// What an `all<Type>` query's filter selects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DocumentFilter {
    /// `_type == "<tag>"`.
    Type(TypeTag),
    /// `_type in ["<tag>", …]` (`allDocument`).
    Types(Box<[TypeTag]>),
}

impl DocumentFilter {
    /// Parses one of the two gen3 forms; anything else says why not.
    pub(crate) fn parse(filter: &str) -> Result<Self, FilterShapeError> {
        if let Some(literal) = filter.strip_prefix("_type == ") {
            let tag: String = json_literal(literal, "string", '"', '"')?;
            return Ok(Self::Type(TypeTag::new(&tag)));
        }
        let list = filter
            .strip_prefix("_type in ")
            .ok_or(FilterShapeError::Prefix)?;
        let tags: Vec<String> = json_literal(list, "array of strings", '[', ']')?;
        Ok(Self::Types(tags.iter().map(|t| TypeTag::new(t)).collect()))
    }
}

/// `text` as exactly one JSON value of type `T`, from its first byte
/// (`open`) to its last (`close`): leading whitespace, trailing bytes or
/// another JSON type is no gen3 form.
fn json_literal<T: serde::de::DeserializeOwned>(
    text: &str,
    expected: &'static str,
    open: char,
    close: char,
) -> Result<T, FilterShapeError> {
    let literal = |cause: &str| FilterShapeError::Literal {
        expected,
        cause: bounded(cause),
    };
    if !(text.starts_with(open) && text.ends_with(close)) {
        return Err(literal(&format!(
            "it must start with `{open}` and end with `{close}`"
        )));
    }
    serde_json::from_str(text).map_err(|e| literal(&e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::{DocumentFilter, TypeTag};

    #[test]
    fn spec_filter_shapes_are_parsed() {
        assert_eq!(
            DocumentFilter::parse(r#"_type == "blog.post""#),
            Ok(DocumentFilter::Type(TypeTag::new("blog.post")))
        );
        assert_eq!(
            DocumentFilter::parse(r#"_type == "a\"bé""#),
            Ok(DocumentFilter::Type(TypeTag::new("a\"bé"))),
            "JSON escapes decode to the tag value"
        );
        assert_eq!(
            DocumentFilter::parse(r#"_type in ["author", "blog.post"]"#),
            Ok(DocumentFilter::Types(
                [TypeTag::new("author"), TypeTag::new("blog.post")].into()
            ))
        );
        assert_eq!(
            DocumentFilter::parse("_type in []"),
            Ok(DocumentFilter::Types([].into())),
            "a studio without document types has an empty allDocument filter"
        );
    }

    #[test]
    fn other_groq_is_no_gen3_form() {
        for filter in [
            r#"_type == "a"] | order(_id)[0"#,
            r#"_type == "a" // c"#,
            r#"_type == "a" "#,
            r#"_type ==  "a""#,
            "_type == 'a'",
            r#"_type in ["a"] || true"#,
            r#"_type in ["a", 1]"#,
            r#"_type in "a""#,
            r#"_type == ["a"]"#,
            r#"!(_type == "a")"#,
            "",
        ] {
            assert!(DocumentFilter::parse(filter).is_err(), "{filter}");
        }
    }
}
