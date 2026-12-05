//! [`ItemIndex`]: the items, references and properties of a `meta` box
//! (ISO/IEC 23008-12 §9), read once into small tables, then queried.
//! Fixed nesting: `meta` → `iinf` → `infe`, `meta` → `iref` → reference,
//! `meta` → `iprp` → `ipco` → property and `iprp` → `ipma`; no recursion
//! (a property is an opaque body, whatever it nests).
//!
//! Reading is O(meta bytes + a log a) for `a` associations (one stable
//! sort); a property lookup is O(log a + the item's associations).

use std::cell::Cell;

use super::boxes::{Fields, FourCc, Walk, wide_ids};
use super::error::HeifError;

const META: FourCc = FourCc(*b"meta");
const PITM: FourCc = FourCc(*b"pitm");
const IINF: FourCc = FourCc(*b"iinf");
const INFE: FourCc = FourCc(*b"infe");
const IREF: FourCc = FourCc(*b"iref");
const IPRP: FourCc = FourCc(*b"iprp");
const IPCO: FourCc = FourCc(*b"ipco");
const IPMA: FourCc = FourCc(*b"ipma");
const AUXL: FourCc = FourCc(*b"auxl");
const AUXC: FourCc = FourCc(*b"auxC");

/// `auxC` types of an alpha plane: MPEG-B CICP (AVIF) and HEVC's.
const ALPHA_TYPES: [&[u8]; 2] = [
    b"urn:mpeg:mpegB:cicp:systems:auxiliary:alpha",
    b"urn:mpeg:hevc:2015:auxid:1",
];

/// The items of a HEIF file and what is known about them.
pub(super) struct ItemIndex<'a> {
    /// The primary item's id (`pitm`).
    pub(super) primary: u32,
    /// `(id, item type)` of every `infe`.
    items: Vec<(u32, FourCc)>,
    /// `(reference type, from, to)` of every item reference.
    references: Vec<(FourCc, u32, u32)>,
    /// The `ipco` property boxes; position 0 is property index 1. At most
    /// `max_heif_boxes` of them, so a position fits in `u16`.
    properties: Vec<(FourCc, &'a [u8])>,
    /// `(item, position in properties)` of every `ipma` association,
    /// stably sorted by item: an item's run keeps the file's order.
    associations: Vec<(u32, u16)>,
    /// Association entries and references the queries have visited: the
    /// work meter the adversarial-layout test bounds.
    visited: Cell<u64>,
}

impl<'a> ItemIndex<'a> {
    /// Reads the body of a `meta` box.
    pub(super) fn read(walk: &mut Walk, meta: &'a [u8]) -> Result<Self, HeifError> {
        let (_version, _flags, fields) = Fields::full(META, meta)?;
        let mut primary = None;
        let mut iprp = None;
        let mut index = Self::default();
        walk.each(META, fields.rest(), |walk, kind, body| match kind {
            PITM => once(&mut primary, pitm(body)?, "two `pitm` boxes"),
            IINF => index.read_iinf(walk, body),
            IREF => index.read_iref(walk, body),
            IPRP => once(&mut iprp, body, "two `iprp` boxes"),
            _ => Ok(()),
        })?;
        if let Some(iprp) = iprp {
            index.read_iprp(walk, iprp)?;
        }
        index.associations.sort_by_key(|&(item, _)| item);
        index.primary = primary.ok_or(HeifError::Malformed("no `pitm` box"))?;
        Ok(index)
    }

    /// The type of item `id` (`av01`, `hvc1`, `grid`, …).
    pub(super) fn item_type(&self, id: u32) -> Option<FourCc> {
        self.items
            .iter()
            .find_map(|&(item, kind)| (item == id).then_some(kind))
    }

    /// `(from, to)` of every reference of type `kind`.
    pub(super) fn references(&self, kind: FourCc) -> impl Iterator<Item = (u32, u32)> + '_ {
        self.references
            .iter()
            .filter(move |&&(of, ..)| of == kind)
            .map(|&(_, from, to)| (from, to))
    }

    /// The body of item `id`'s first property of type `kind`.
    pub(super) fn property(&self, id: u32, kind: FourCc) -> Option<&'a [u8]> {
        let start = self.associations.partition_point(|&(item, _)| item < id);
        let end = self.associations.partition_point(|&(item, _)| item <= id);
        let run = self.associations.get(start..end).unwrap_or_default();
        self.visit(run.len() + 1);
        run.iter()
            .filter_map(|&(_, at)| self.properties.get(usize::from(at)))
            .find_map(|&(of, body)| (of == kind).then_some(body))
    }

    /// Whether an auxiliary item of the primary one (an `auxl` reference to
    /// it) has an `auxC` naming an alpha plane. Each auxiliary is checked
    /// once, however often it is referenced. O(r log r + lookups).
    pub(super) fn has_alpha(&self) -> Result<bool, HeifError> {
        let mut auxiliaries: Vec<u32> = self
            .references(AUXL)
            .filter(|&(_, to)| to == self.primary)
            .map(|(from, _)| from)
            .collect();
        self.visit(self.references.len());
        auxiliaries.sort_unstable();
        auxiliaries.dedup();
        for auxiliary in auxiliaries {
            let Some(aux_c) = self.property(auxiliary, AUXC) else {
                continue;
            };
            let (_version, _flags, fields) = Fields::full(AUXC, aux_c)?;
            let aux_type = fields.rest().split(|&byte| byte == 0).next();
            if aux_type.is_some_and(|aux_type| ALPHA_TYPES.contains(&aux_type)) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn visit(&self, entries: usize) {
        self.visited
            .set(self.visited.get().saturating_add(entries as u64));
    }

    fn read_iinf(&mut self, walk: &mut Walk, body: &'a [u8]) -> Result<(), HeifError> {
        let (version, _flags, mut fields) = Fields::full(IINF, body)?;
        // The entry count: the `infe` boxes themselves are counted.
        let _entry_count = fields.id(version != 0)?;
        walk.each(IINF, fields.rest(), |_, kind, body| {
            if kind == INFE {
                self.items.push(infe(body)?);
            }
            Ok(())
        })
    }

    fn read_iref(&mut self, walk: &mut Walk, body: &'a [u8]) -> Result<(), HeifError> {
        let (version, _flags, fields) = Fields::full(IREF, body)?;
        let wide = wide_ids(IREF, version)?;
        walk.each(IREF, fields.rest(), |_, kind, body| {
            let mut fields = Fields::new(kind, body);
            let from = fields.id(wide)?;
            for _ in 0..fields.u16()? {
                self.references.push((kind, from, fields.id(wide)?));
            }
            Ok(())
        })
    }

    fn read_iprp(&mut self, walk: &mut Walk, body: &'a [u8]) -> Result<(), HeifError> {
        let mut ipco = None;
        let mut ipmas = Vec::new();
        walk.each(IPRP, body, |_, kind, body| match kind {
            IPCO => once(&mut ipco, body, "two `ipco` boxes"),
            IPMA => {
                ipmas.push(body);
                Ok(())
            }
            _ => Ok(()),
        })?;
        if let Some(ipco) = ipco {
            walk.each(IPCO, ipco, |_, kind, body| {
                self.properties.push((kind, body));
                Ok(())
            })?;
        }
        ipmas.into_iter().try_for_each(|ipma| self.read_ipma(ipma))
    }

    /// Reads an `ipma` box, after `ipco` (its indices point into it).
    /// Index 0 means "no property" and is skipped; the essential bit (the
    /// top bit of either width) is masked off.
    fn read_ipma(&mut self, body: &[u8]) -> Result<(), HeifError> {
        let (version, flags, mut fields) = Fields::full(IPMA, body)?;
        let wide = wide_ids(IPMA, version)?;
        for _ in 0..fields.u32()? {
            let item = fields.id(wide)?;
            for _ in 0..fields.u8()? {
                let index = if flags & 1 == 1 {
                    fields.u16()? & 0x7FFF
                } else {
                    u16::from(fields.u8()? & 0x7F)
                };
                let Some(at) = index.checked_sub(1) else {
                    continue;
                };
                if usize::from(at) >= self.properties.len() {
                    return Err(HeifError::Malformed(
                        "an `ipma` index past the `ipco` properties",
                    ));
                }
                self.associations.push((item, at));
            }
        }
        Ok(())
    }
}

impl Default for ItemIndex<'_> {
    fn default() -> Self {
        Self {
            primary: 0,
            items: Vec::new(),
            references: Vec::new(),
            properties: Vec::new(),
            associations: Vec::new(),
            visited: Cell::new(0),
        }
    }
}

/// Stores the only `value` of a box that may appear once.
fn once<T>(slot: &mut Option<T>, value: T, twice: &'static str) -> Result<(), HeifError> {
    match slot.replace(value) {
        Some(_) => Err(HeifError::Malformed(twice)),
        None => Ok(()),
    }
}

/// The primary item id of a `pitm` box; item id 0 is reserved.
fn pitm(body: &[u8]) -> Result<u32, HeifError> {
    let (version, _flags, mut fields) = Fields::full(PITM, body)?;
    match fields.id(wide_ids(PITM, version)?)? {
        0 => Err(HeifError::Malformed("the primary item id is 0")),
        id => Ok(id),
    }
}

/// `(id, item type)` of an `infe` box: version 2 (16-bit id) or 3 (32-bit);
/// older ones have no item type, newer ones are unknown.
fn infe(body: &[u8]) -> Result<(u32, FourCc), HeifError> {
    let (version, _flags, mut fields) = Fields::full(INFE, body)?;
    let wide = match version {
        2 => false,
        3 => true,
        _ => {
            return Err(HeifError::Unsupported {
                of: INFE,
                what: "a version other than 2 or 3",
            });
        }
    };
    let id = fields.id(wide)?;
    let _protection_index = fields.u16()?;
    Ok((id, FourCc(fields.array()?)))
}

/// The work of the item queries on an adversarial layout, counted by the
/// index's own meter (never a wall clock).
#[cfg(test)]
mod tests {
    use super::*;

    const REFERENCES: u32 = 65_000;
    const ASSOCIATIONS: u32 = 127_000;

    /// The review's layout, as large as the `meta` cap admits: 65k `auxl`
    /// references to the primary item from distinct auxiliaries, and 127k
    /// associations, all on one of those auxiliaries. A scan of every
    /// association per reference would visit 65k × 127k ≈ 8e9 entries.
    fn adversarial() -> ItemIndex<'static> {
        let mut index = ItemIndex {
            primary: 1,
            properties: vec![(FourCc(*b"free"), &[][..])],
            ..ItemIndex::default()
        };
        index.references = (2..2 + REFERENCES).map(|from| (AUXL, from, 1)).collect();
        index.associations = (0..ASSOCIATIONS).map(|_| (2, 0)).collect();
        index
    }

    #[test]
    fn has_alpha_work_is_near_linear_on_an_adversarial_layout() {
        let index = adversarial();
        assert!(!index.has_alpha().unwrap());
        let linear = u64::from(REFERENCES + ASSOCIATIONS);
        assert!(
            index.visited.get() <= 2 * linear,
            "visited {} entries for {linear} references and associations",
            index.visited.get()
        );
    }

    #[test]
    fn a_repeated_auxiliary_is_checked_once() {
        let mut index = adversarial();
        index.references = (0..REFERENCES).map(|_| (AUXL, 2, 1)).collect();
        assert!(!index.has_alpha().unwrap());
        // One pass over the references, one lookup of the single auxiliary.
        let expected = u64::from(REFERENCES) + u64::from(ASSOCIATIONS) + 1;
        assert_eq!(index.visited.get(), expected);
    }

    #[test]
    fn property_returns_the_first_of_its_type_in_file_order() {
        let mut index = ItemIndex {
            properties: vec![
                (FourCc(*b"ispe"), &b"first"[..]),
                (FourCc(*b"ispe"), &b"second"[..]),
            ],
            ..ItemIndex::default()
        };
        index.associations = vec![(3, 1), (2, 0), (2, 1), (1, 1)];
        index.associations.sort_by_key(|&(item, _)| item);
        assert_eq!(index.property(2, FourCc(*b"ispe")), Some(&b"first"[..]));
        assert_eq!(index.property(3, FourCc(*b"ispe")), Some(&b"second"[..]));
        assert_eq!(index.property(4, FourCc(*b"ispe")), None);
    }
}
