//! The optional field forms: 32-bit item ids, a 32-bit `iinf` count,
//! 15-bit property indices, and the `infe` versions; and which brand wins.

use liberty_image::encode::SourceFormat;
use liberty_image::exec::{AssetMeta, HeaderErrorKind};

use super::build::{Heif, Widths, irot};

const ALPHA_URN: &str = "urn:mpeg:mpegB:cicp:systems:auxiliary:alpha";

/// Format, size and alpha, asserting the header was read.
fn facts(heif: &Heif) -> (SourceFormat, u32, u32, bool) {
    let meta = AssetMeta::probe(&heif.bytes()).unwrap();
    assert_eq!(meta.unreadable_header, None);
    (meta.format, meta.width, meta.height, meta.has_alpha)
}

#[test]
fn ids_above_16_bits_in_pitm_infe_v3_iref_and_ipma_v1() {
    let mut heif = Heif::still(*b"avif", *b"av01", 64, 48);
    heif.primary = 70_000;
    heif.items[0].id = 70_000;
    heif.widths = Widths {
        ids: true,
        ..Widths::default()
    };
    let heif = heif.with_auxiliary(70_001, ALPHA_URN);
    assert_eq!(facts(&heif), (SourceFormat::Avif, 64, 48, true));
}

#[test]
fn an_iinf_v1_entry_count_of_32_bits() {
    let mut heif = Heif::still(*b"mif1", *b"hvc1", 64, 48);
    heif.widths.iinf_count = true;
    assert_eq!(facts(&heif), (SourceFormat::Heic, 64, 48, false));
}

#[test]
fn fifteen_bit_indices_with_the_essential_bit_masked() {
    let mut heif = Heif::still(*b"heic", *b"hvc1", 64, 48).with_property(1, irot(1));
    heif.widths.indices = true;
    assert_eq!(facts(&heif), (SourceFormat::Heic, 48, 64, false));
}

#[test]
fn infe_versions_other_than_2_and_3_are_unsupported() {
    for version in [1, 4] {
        let mut bytes = Heif::still(*b"avif", *b"av01", 8, 8).bytes();
        let infe_at = bytes.windows(4).position(|w| w == b"infe").unwrap();
        bytes[infe_at + 4] = version;
        let meta = AssetMeta::probe(&bytes).unwrap();
        let reason = meta.unreadable_header.expect("unreadable");
        assert_eq!(reason.kind, HeaderErrorKind::Unsupported, "infe v{version}");
    }
}

#[test]
fn the_major_brand_wins_then_the_first_compatible_one() {
    let branded = |major: [u8; 4], compatible: Vec<[u8; 4]>| Heif {
        major,
        compatible,
        ..Heif::still(major, *b"hvc1", 8, 8)
    };
    let cases = [
        (branded(*b"heic", vec![*b"avif"]), SourceFormat::Heic),
        (branded(*b"avif", vec![*b"heic"]), SourceFormat::Avif),
        (
            branded(*b"mif1", vec![*b"heic", *b"avif"]),
            SourceFormat::Heic,
        ),
        (
            branded(*b"mif1", vec![*b"avif", *b"heic"]),
            SourceFormat::Avif,
        ),
    ];
    for (heif, format) in cases {
        assert_eq!(facts(&heif).0, format, "{:?}", heif.major);
    }
}
