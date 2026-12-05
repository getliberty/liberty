//! Splits an expression into the next step to match (the head) and what
//! follows it (the tail), spreading unions into one pair per alternative
//! (`descend` in `@sanity/mutator`).

use crate::error::{ApplyFault, Fault};
use crate::path::ast::Expr;

/// A head to match next and the path (always an [`Expr::Path`]) after it.
pub(crate) type HeadTail = (Expr, Option<Expr>);

/// Splits `tail` into head/tail pairs.
pub(crate) fn descend(tail: &Expr) -> Result<Vec<HeadTail>, Fault> {
    let (head, rest) = split_if_path(tail);
    let Some(head) = head else {
        return Err(ApplyFault::EmptyPath.into());
    };
    Ok(spread_if_union_head(head, rest))
}

fn split_if_path(expr: &Expr) -> (Option<Expr>, Option<Vec<Expr>>) {
    let Expr::Path(nodes) = expr else {
        return (Some(expr.clone()), None);
    };
    match nodes.split_first() {
        None => (None, None),
        Some((first, [])) => (Some(first.clone()), None),
        Some((first, rest)) => (Some(first.clone()), Some(rest.to_vec())),
    }
}

fn concat_paths(first: Option<Vec<Expr>>, second: Option<&Vec<Expr>>) -> Option<Expr> {
    if first.is_none() && second.is_none() {
        return None;
    }
    let mut nodes = first.unwrap_or_default();
    nodes.extend(second.into_iter().flatten().cloned());
    Some(Expr::Path(nodes))
}

fn spread_if_union_head(head: Expr, tail: Option<Vec<Expr>>) -> Vec<HeadTail> {
    let Expr::Union(alternatives) = head else {
        return vec![(head, tail.map(Expr::Path))];
    };
    alternatives
        .into_iter()
        .filter_map(|node| {
            if let Expr::Path(_) = node {
                let (sub_head, sub_tail) = split_if_path(&node);
                // An empty path has no head; the JS original would carry a
                // null head that never matches anything.
                sub_head.map(|h| (h, concat_paths(sub_tail, tail.as_ref())))
            } else {
                Some((node, tail.clone().map(Expr::Path)))
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;
    use crate::path::{Path, to_path};

    fn state(pairs: &[HeadTail]) -> String {
        let inner: Vec<String> = pairs
            .iter()
            .map(|(head, tail)| {
                format!(
                    "<{}|{}]",
                    to_path(head),
                    tail.as_ref().map_or_default(to_path)
                )
            })
            .collect();
        format!("({})", inner.join(", "))
    }

    /// The `descend.test.ts` table: every level of head/tail splits.
    #[test]
    fn descent_cases() {
        let text = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/path_cases.json"
        ));
        let all: Value = serde_json::from_str(text).expect("the fixture is JSON");
        let cases = all["descend"]
            .as_array()
            .cloned()
            .expect("the fixture holds an array");
        assert_eq!(cases.len(), 6);
        for case in cases {
            let path = case[0].as_str().expect("the fixture holds a string");
            let parsed = Path::parse(path).unwrap_or_else(|e| panic!("{e}"));
            let mut levels = Vec::new();
            let mut current = descend(parsed.expr()).unwrap_or_else(|e| panic!("{e:?}"));
            while !current.is_empty() {
                levels.push(Value::from(state(&current)));
                let mut next = Vec::new();
                for tail in current.iter().filter_map(|(_, tail)| tail.as_ref()) {
                    next.extend(descend(tail).unwrap_or_else(|e| panic!("{e:?}")));
                }
                current = next;
            }
            assert_eq!(Value::Array(levels), case[1], "{path}");
        }
    }
}
