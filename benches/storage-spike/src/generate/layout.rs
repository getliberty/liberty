//! Which global position holds which type and `_id`: published slots
//! interleaved by a modular permutation, drafts after them.

use super::rng::{Rng, id_for};

/// Slots `0..CATEGORIES` of the published range are the categories.
pub const CATEGORIES: u64 = 100;

/// Which global index range holds which type; drafts follow the published range.
pub struct Layout {
    pub published: u64,
    pub drafts: u64,
    /// Type ranges over *slots*; position `k` (load order, `id_for(k)`) maps to slot
    /// `k * mult mod published`, so types are interleaved on disk instead of clustered.
    ranges: Vec<(&'static str, u64, u64)>,
    mult: u64,
    inv: u64,
}

impl Layout {
    pub fn new(total: u64) -> Self {
        let drafts = total / 20;
        let published = total - drafts;
        let shares: [(&'static str, f64); 9] = [
            ("author", 0.05),
            ("tag", 0.04),
            ("article", 0.40),
            ("product", 0.15),
            ("page", 0.10),
            ("event", 0.08),
            ("review", 0.08),
            ("person", 0.08),
            ("sanity.imageAsset", 1.0), // the remainder
        ];
        let mut ranges = vec![("category", 0, CATEGORIES.min(published))];
        let mut start = CATEGORIES.min(published);
        for (ty, share) in shares {
            let end = if share >= 1.0 {
                published
            } else {
                (start + (published as f64 * share) as u64).min(published)
            };
            ranges.push((ty, start, end));
            start = end;
        }
        let mut mult = 1_000_003u64;
        while gcd(mult, published.max(1)) != 1 {
            mult += 2;
        }
        let inv = mod_inverse(mult, published.max(1));
        Self {
            published,
            drafts,
            ranges,
            mult,
            inv,
        }
    }

    fn slot_of(&self, k: u64) -> u64 {
        ((u128::from(k) * u128::from(self.mult)) % u128::from(self.published.max(1))) as u64
    }

    /// `_id` of the published document in slot `s` (slots `0..CATEGORIES` are the categories).
    pub fn id_of_slot(&self, s: u64) -> String {
        id_for(((u128::from(s) * u128::from(self.inv)) % u128::from(self.published.max(1))) as u64)
    }

    pub fn total(&self) -> u64 {
        self.published + self.drafts
    }

    pub fn types(&self) -> Vec<&'static str> {
        self.ranges.iter().map(|r| r.0).collect()
    }

    pub fn range(&self, ty: &str) -> (u64, u64) {
        self.ranges
            .iter()
            .find(|r| r.0 == ty)
            .map_or((0, 0), |r| (r.1, r.2))
    }

    fn type_of(&self, k: u64) -> &'static str {
        let i = self.slot_of(k);
        self.ranges
            .iter()
            .find(|r| i >= r.1 && i < r.2)
            .map_or("article", |r| r.0)
    }

    /// Published index the draft `j` overlays, or `None` for a draft-only document.
    fn overlay_base(&self, j: u64) -> Option<u64> {
        let overlays = self.drafts * 4 / 5;
        (j < overlays).then(|| j * (self.published / overlays.max(1)))
    }

    /// The `_id` and `_type` of the document at global position `k` (`0..total`).
    pub fn id_at(&self, k: u64) -> (String, &'static str) {
        if k < self.published {
            return (id_for(k), self.type_of(k));
        }
        let j = k - self.published;
        match self.overlay_base(j) {
            Some(base) => (format!("drafts.{}", id_for(base)), self.type_of(base)),
            None => (format!("drafts.{}", id_for(self.published + j)), "article"),
        }
    }

    pub fn random_id_of(&self, ty: &str, rng: &mut Rng) -> String {
        let (a, b) = self.range(ty);
        self.id_of_slot(a + rng.below(b - a))
    }
}

fn gcd(a: u64, b: u64) -> u64 {
    if b == 0 { a } else { gcd(b, a % b) }
}

/// Extended Euclid: `value⁻¹ mod modulus` (both coprime).
fn mod_inverse(value: u64, modulus: u64) -> u64 {
    let (mut coef, mut next_coef) = (0i128, 1i128);
    let (mut rem, mut next_rem) = (i128::from(modulus), i128::from(value % modulus));
    while next_rem != 0 {
        let quot = rem / next_rem;
        (coef, next_coef) = (next_coef, coef - quot * next_coef);
        (rem, next_rem) = (next_rem, rem - quot * next_rem);
    }
    coef.rem_euclid(i128::from(modulus)) as u64
}
