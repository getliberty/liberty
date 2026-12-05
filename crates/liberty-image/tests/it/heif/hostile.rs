//! Hostile and unusual box layouts: 64-bit and size-0 boxes, duplicates,
//! reserved ids, nesting the walker never enters, and the quadratic alpha
//! layout of the A9-HEIF review.

use liberty_core::Limits;
use liberty_image::encode::SourceFormat;
use liberty_image::exec::{AssetMeta, ExecError, HeaderErrorKind};

use super::build::{Heif, Item, boxed, full, large};

fn still() -> Heif {
    Heif::still(*b"avif", *b"av01", 64, 48)
}

/// `ftyp` followed by `meta` as `meta_box` writes it.
fn with_meta(meta_box: impl FnOnce(&[u8]) -> Vec<u8>) -> Vec<u8> {
    let heif = still();
    [heif.ftyp(), meta_box(&heif.meta_body())].concat()
}

fn size(bytes: &[u8]) -> (u32, u32) {
    let meta = AssetMeta::probe(bytes).unwrap();
    assert_eq!(meta.unreadable_header, None);
    assert_eq!(meta.format, SourceFormat::Avif);
    (meta.width, meta.height)
}

fn unreadable(bytes: &[u8]) -> HeaderErrorKind {
    let meta = AssetMeta::probe(bytes).unwrap();
    assert_eq!(meta.format, SourceFormat::Other);
    meta.unreadable_header.expect("an unreadable header").kind
}

fn refused(bytes: &[u8]) -> bool {
    matches!(AssetMeta::probe(bytes), Err(ExecError::DecoderLimit(_)))
}

#[test]
fn sixty_four_bit_box_sizes() {
    let valid = with_meta(|body| large(*b"meta", 16 + body.len() as u64, body));
    assert_eq!(size(&valid), (64, 48));
    let below_header = with_meta(|body| large(*b"meta", 12, body));
    assert_eq!(unreadable(&below_header), HeaderErrorKind::Malformed);
    let past_the_file = with_meta(|body| large(*b"meta", 1 << 40, body));
    assert_eq!(unreadable(&past_the_file), HeaderErrorKind::Truncated);
}

#[test]
fn a_size_0_meta_runs_to_the_end_under_the_cap() {
    let to_end = |body: &[u8]| [&0u32.to_be_bytes()[..], b"meta", body].concat();
    assert_eq!(size(&with_meta(to_end)), (64, 48));
    let limit = usize::try_from(Limits::DEFAULT.image.max_heif_meta_bytes).unwrap();
    let mut padded = still();
    padded.properties.push(boxed(*b"free", &vec![0; limit]));
    let over = [padded.ftyp(), to_end(&padded.meta_body())].concat();
    assert!(refused(&over));
}

#[test]
fn ftyp_of_size_0_or_over_4_kib_is_malformed() {
    let heif = still();
    let mut ftyp_to_end = heif.bytes();
    ftyp_to_end[..4].copy_from_slice(&[0; 4]);
    assert_eq!(unreadable(&ftyp_to_end), HeaderErrorKind::Malformed);
    let wide = Heif {
        compatible: vec![*b"mif1"; 1100],
        ..still()
    };
    assert_eq!(unreadable(&wide.bytes()), HeaderErrorKind::Malformed);
}

#[test]
fn a_second_pitm_and_primary_item_0_are_malformed() {
    let twice = with_meta(|body| {
        let second = full(*b"pitm", 0, 0, &1u16.to_be_bytes());
        boxed(*b"meta", &[body, &second].concat())
    });
    assert_eq!(unreadable(&twice), HeaderErrorKind::Malformed);
    let mut zero = still();
    zero.primary = 0;
    zero.items[0].id = 0;
    assert_eq!(unreadable(&zero.bytes()), HeaderErrorKind::Malformed);
}

#[test]
fn properties_are_opaque_however_deep_they_nest() {
    let deep = (0..200).fold(Vec::new(), |inner, _| boxed(*b"xxxx", &inner));
    let heif = still().with_property(1, deep);
    assert_eq!(size(&heif.bytes()), (64, 48));
}

#[test]
fn an_ipma_index_of_0_is_skipped() {
    let mut heif = still();
    heif.items[0].properties = vec![0, 1, 0];
    assert_eq!(size(&heif.bytes()), (64, 48));
}

/// The review's quadratic layout within the caps: one auxiliary
/// referenced 60 000 times by one `auxl` box, and 60 000 associations on it
/// (240 `ipma` entries of 250). A scan of every association per reference
/// is 3.6e9 steps; the index answers it in one lookup (the work bound
/// itself is the unit test in `heif/items/tests.rs`).
#[test]
fn many_references_to_an_auxiliary_with_many_associations() {
    let mut heif = still();
    heif.references.push((*b"auxl", 2, vec![1; 60_000]));
    for _ in 0..240 {
        heif.items.push(Item {
            id: 2,
            kind: *b"av01",
            properties: vec![1; 250],
        });
    }
    let meta = AssetMeta::probe(&heif.bytes()).unwrap();
    assert_eq!(meta.unreadable_header, None);
    assert!(!meta.has_alpha);
}
