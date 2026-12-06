//! Variant ranks of a perspective stack: which variant wins over which
//! (task R2).
//!
//! A perspective is compiled once per evaluation into a [`Shape`]; overlay
//! shapes carry their [`Ranks`], the variants they read, best first, with
//! the published variant always present (the implicit bottom layer). The
//! id grammar (`drafts.`, `versions.<release>.`) is `liberty_core`'s
//! [`DocumentVariant`]; only [`variant_name`] knows how the
//! `documents.variant` column spells a variant.

use liberty_core::{DocumentVariant, Perspective, PerspectiveLayer};

/// How a perspective presents stored rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Shape {
    /// Every row, unchanged.
    Raw,
    /// Published rows only, unchanged.
    Published,
    /// One winner per base id; `_id` becomes the base id and
    /// `_originalId` the stored id.
    Overlay(Ranks),
}

/// The variants an overlay reads, best first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Ranks(Vec<DocumentVariant>);

impl Shape {
    /// The shape of `perspective`. Repeated layers count once (first
    /// position); `published` is appended when the stack does not name it.
    /// `O(layers²)` over at most 200 layers.
    pub(crate) fn of(perspective: &Perspective) -> Self {
        let layers: &[PerspectiveLayer] = match perspective {
            Perspective::Raw => return Self::Raw,
            Perspective::Published => return Self::Published,
            Perspective::Drafts => &[PerspectiveLayer::Drafts],
            Perspective::Stack(stack) => stack.layers(),
        };
        let mut variants: Vec<DocumentVariant> = Vec::with_capacity(layers.len() + 1);
        let layer_variants = layers
            .iter()
            .map(|layer| match layer {
                PerspectiveLayer::Release(release) => DocumentVariant::Version(release.clone()),
                PerspectiveLayer::Drafts => DocumentVariant::Draft,
                PerspectiveLayer::Published => DocumentVariant::Published,
            })
            .chain([DocumentVariant::Published]);
        for variant in layer_variants {
            if !variants.contains(&variant) {
                variants.push(variant);
            }
        }
        Self::Overlay(Ranks(variants))
    }
}

impl Ranks {
    /// The rank of `variant` (0 = best), `None` when the overlay does not
    /// read it.
    pub(crate) fn rank(&self, variant: &DocumentVariant) -> Option<usize> {
        self.0.iter().position(|known| known == variant)
    }

    /// The `documents.variant` names, best first (bound into the overlay
    /// SQL).
    pub(crate) fn variant_names(&self) -> Vec<String> {
        self.0
            .iter()
            .map(|variant| variant_name(variant).to_owned())
            .collect()
    }

    /// Per variant, the id prefix that turns a base id into that variant's
    /// id, best first (bound into the overlay SQL).
    pub(crate) fn id_prefixes(&self) -> Vec<String> {
        self.0.iter().map(DocumentVariant::id_prefix).collect()
    }
}

/// The `documents.variant` name of `variant`: `''`, `'drafts'` or the
/// release id, as `liberty_sql.variant` (migration 0002) computes it from
/// a stored id. Pinned to the SQL by `tests/it/ids_sql.rs` and the overlay
/// property tests (`tests/it/query/overlay_sql.rs`).
fn variant_name(variant: &DocumentVariant) -> &str {
    match variant {
        DocumentVariant::Published => "",
        DocumentVariant::Draft => "drafts",
        DocumentVariant::Version(release) => release.as_str(),
    }
}

#[cfg(test)]
mod tests {
    use liberty_core::{DocumentVariant, Perspective};

    use super::{Ranks, Shape};

    fn ranks(text: &str) -> Ranks {
        match Shape::of(&text.parse::<Perspective>().unwrap()) {
            Shape::Overlay(ranks) => ranks,
            other => panic!("{text}: {other:?}"),
        }
    }

    #[test]
    fn stacks_rank_in_order_with_published_last() {
        assert_eq!(ranks("drafts").variant_names(), ["drafts", ""]);
        assert_eq!(
            ranks("rA,rB,drafts").variant_names(),
            ["rA", "rB", "drafts", ""]
        );
        assert_eq!(ranks("rA,published").variant_names(), ["rA", ""]);
        assert_eq!(ranks("rA,rA").variant_names(), ["rA", ""]);
        assert_eq!(
            ranks("rA,drafts").id_prefixes(),
            ["versions.rA.", "drafts.", ""]
        );
        assert_eq!(ranks("rA,drafts").rank(&DocumentVariant::Draft), Some(1));
        assert_eq!(ranks("rA").rank(&DocumentVariant::Draft), None);
    }

    #[test]
    fn keywords_have_no_ranks() {
        assert_eq!(Shape::of(&Perspective::Raw), Shape::Raw);
        assert_eq!(Shape::of(&Perspective::Published), Shape::Published);
    }
}
