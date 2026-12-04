//! A node as a plain attribute chain `a.b.c` read from `@`: what scan
//! pushdown (`eval::pushdown`: constraints and order keys) and batched
//! `->` (`eval::nodes::deref`) read from a document. `O(chain)`.

use std::collections::HashSet;
use std::sync::Arc;

use super::{Node, NodeKind, ObjectItem};
use crate::source::AttrPath;
use crate::syntax::Span;
use crate::value::Key;

impl Node {
    /// The attribute chain this node reads from `@`, if it is one: at
    /// least one key, rooted at `This`.
    pub(crate) fn attribute_path(&self) -> Option<AttrPath> {
        let mut keys = Vec::new();
        let mut at = self;
        while let NodeKind::AttributeAccess { base, key } = &at.kind {
            keys.push(key.clone());
            at = base;
        }
        if !matches!(at.kind, NodeKind::This) || keys.is_empty() {
            return None;
        }
        keys.reverse();
        Some(AttrPath::new(keys))
    }

    /// A [`NodeKind::Map`] node with its unconditional `->` paths precomputed
    /// once at lowering (`O(body)` expected time).
    pub(crate) fn map(base: Self, body: Self, span: Span) -> Self {
        let deref_paths = deref_paths(&body);
        Self::new(
            NodeKind::Map {
                base: Box::new(base),
                body: Box::new(body),
                deref_paths,
            },
            span,
        )
    }
}

/// The deduplicated plain paths of the element a map body unconditionally
/// dereferences (`a.b->…`), in first-seen order: its expression and the
/// fields of a projection of the element. Others (inside filters, nested
/// maps, conditional splats or a dereferenced projection) are left to a
/// lookup each. `O(body)` expected time using a hash set (`O(k)` dedup).
pub(crate) fn deref_paths(body: &Node) -> Arc<[AttrPath]> {
    let mut paths = Vec::new();
    let mut seen = HashSet::new();
    collect_deref_paths(body, &mut paths, &mut seen);
    if paths.is_empty() {
        Arc::from([])
    } else {
        Arc::from(paths)
    }
}

fn collect_deref_paths(node: &Node, paths: &mut Vec<AttrPath>, seen: &mut HashSet<Vec<Key>>) {
    match &node.kind {
        NodeKind::Deref { base } => {
            if let Some(path) = base.attribute_path()
                && seen.insert(path.keys().to_vec())
            {
                paths.push(path);
            }
            collect_deref_paths(base, paths, seen);
        }
        NodeKind::AttributeAccess { base, .. } | NodeKind::ElementAccess { base, .. } => {
            collect_deref_paths(base, paths, seen);
        }
        NodeKind::Projection { base, object, .. } => {
            collect_deref_paths(base, paths, seen);
            if matches!(base.kind, NodeKind::This) {
                collect_object_deref_paths(object, paths, seen);
            }
        }
        NodeKind::Object(object) => collect_object_deref_paths(object, paths, seen),
        _ => {}
    }
}

fn collect_object_deref_paths(
    object: &[ObjectItem],
    paths: &mut Vec<AttrPath>,
    seen: &mut HashSet<Vec<Key>>,
) {
    for item in object {
        match item {
            ObjectItem::Attribute { value, .. } | ObjectItem::Splat(value) => {
                collect_deref_paths(value, paths, seen);
            }
            // Runs only when its condition holds.
            ObjectItem::ConditionalSplat { .. } => {}
        }
    }
}
