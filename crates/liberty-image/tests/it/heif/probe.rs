//! AVIF and HEIC: sniffed from `ftyp` brands (or the primary item), sized
//! from the `meta` box, never decoded.

use image::{DynamicImage, RgbImage, RgbaImage};
use liberty_core::Limits;
use liberty_image::encode::SourceFormat;
use liberty_image::exec::{AssetMeta, ExecError, HeaderErrorKind, encode_avif, sniff};

use super::build::{Heif, Item, boxed, full, imir, irot, ispe};

const ALPHA_URN: &str = "urn:mpeg:mpegB:cicp:systems:auxiliary:alpha";
const HEVC_ALPHA_URN: &str = "urn:mpeg:hevc:2015:auxid:1";

fn sniffed(bytes: &[u8]) -> Option<SourceFormat> {
    sniff(bytes).unwrap()
}

fn probe(bytes: &[u8]) -> AssetMeta {
    AssetMeta::probe(bytes).unwrap()
}

/// The probe's size, alpha and format of `heif`.
fn facts(heif: &Heif) -> (SourceFormat, u32, u32, bool) {
    let meta = probe(&heif.bytes());
    assert_eq!(meta.unreadable_header, None);
    (meta.format, meta.width, meta.height, meta.has_alpha)
}

#[test]
fn avif_by_its_major_brand_is_sized_from_ispe() {
    let avif = Heif::still(*b"avif", *b"av01", 640, 480);
    assert_eq!(facts(&avif), (SourceFormat::Avif, 640, 480, false));
    let meta = probe(&avif.bytes());
    assert!(!meta.format.is_decodable());
    assert_eq!((meta.frames, meta.animated), (1, false));
}

#[test]
fn avif_by_a_compatible_brand() {
    let avif = Heif {
        major: *b"mif1",
        compatible: vec![*b"miaf", *b"avif"],
        ..Heif::still(*b"avif", *b"av01", 3, 2)
    };
    assert_eq!(facts(&avif).0, SourceFormat::Avif);
}

#[test]
fn heic_brands_name_heic() {
    for brand in [b"heic", b"heix", b"heim", b"heis", b"hevc", b"hevx"] {
        let heic = Heif::still(*brand, *b"hvc1", 4032, 3024);
        assert_eq!(facts(&heic), (SourceFormat::Heic, 4032, 3024, false));
    }
    assert_eq!(SourceFormat::Heic.content_type(), "image/heic");
    assert_eq!(SourceFormat::Heic.extension(), Some("heic"));
}

#[test]
fn a_bare_mif1_file_is_named_by_its_primary_item() {
    let bare = |kind: [u8; 4]| Heif {
        major: *b"mif1",
        compatible: vec![*b"mif1", *b"miaf"],
        ..Heif::still(*b"mif1", kind, 8, 8)
    };
    assert_eq!(sniffed(&bare(*b"av01").bytes()), Some(SourceFormat::Avif));
    assert_eq!(sniffed(&bare(*b"hvc1").bytes()), Some(SourceFormat::Heic));
    assert_eq!(sniffed(&bare(*b"jpeg").bytes()), Some(SourceFormat::Other));
    let mut unreadable = bare(*b"av01").bytes();
    unreadable.truncate(unreadable.len() - 4);
    // A HEIF file all the same: unreadable, not unknown.
    assert!(matches!(sniff(&unreadable), Err(ExecError::Decode(_))));
    assert_eq!(probe(&unreadable).format, SourceFormat::Other);
    assert!(probe(&unreadable).unreadable_header.is_some());
}

/// An iPhone photo: a `grid` of 512² HEVC tiles whose own `ispe` is the
/// image size.
fn grid(major: [u8; 4]) -> Heif {
    let mut heif = Heif::still(major, *b"grid", 1000, 600);
    heif.properties.push(ispe(512, 512));
    for id in 2..=5 {
        heif.items.push(Item {
            id,
            kind: *b"hvc1",
            properties: vec![2],
        });
        heif.references.push((*b"dimg", 1, vec![id]));
    }
    heif
}

#[test]
fn a_grid_uses_its_own_ispe_and_its_tiles_coding() {
    assert_eq!(
        facts(&grid(*b"heic")),
        (SourceFormat::Heic, 1000, 600, false)
    );
    let bare = Heif {
        major: *b"mif1",
        compatible: vec![*b"mif1"],
        ..grid(*b"mif1")
    };
    assert_eq!(sniffed(&bare.bytes()), Some(SourceFormat::Heic));
}

#[test]
fn odd_quarter_turns_swap_the_sides_and_mirrors_do_not() {
    let base = || Heif::still(*b"heic", *b"hvc1", 400, 300);
    for (heif, size) in [
        (base().with_property(1, irot(1)), (300, 400)),
        (base().with_property(1, irot(2)), (400, 300)),
        (base().with_property(1, irot(3)), (300, 400)),
        (base().with_property(1, imir(1)), (400, 300)),
    ] {
        let (_, width, height, _) = facts(&heif);
        assert_eq!((width, height), size);
    }
}

#[test]
fn alpha_comes_from_an_auxiliary_alpha_item() {
    for urn in [ALPHA_URN, HEVC_ALPHA_URN] {
        let avif = Heif::still(*b"avif", *b"av01", 20, 10).with_auxiliary(2, urn);
        assert!(facts(&avif).3, "{urn}");
    }
    let depth = Heif::still(*b"avif", *b"av01", 20, 10)
        .with_auxiliary(2, "urn:mpeg:mpegB:cicp:systems:auxiliary:depth");
    assert!(!facts(&depth).3);
}

#[test]
fn our_own_avif_encoder_output_is_read_back() {
    // An independent container writer (ravif's avif-serialize) against the walker.
    let rgb = DynamicImage::ImageRgb8(RgbImage::new(33, 17));
    let rgba = DynamicImage::ImageRgba8(RgbaImage::from_pixel(33, 17, [9, 9, 9, 128].into()));
    for (image, alpha) in [(rgb, false), (rgba, true)] {
        let meta = probe(&encode_avif(&image, 60, 10).unwrap());
        assert_eq!(meta.unreadable_header, None);
        let read = (meta.format, meta.width, meta.height, meta.has_alpha);
        assert_eq!(read, (SourceFormat::Avif, 33, 17, alpha));
    }
}

#[test]
fn mp4_brands_are_no_image() {
    let ftyp = boxed(*b"ftyp", b"isom\0\0\x02\0isomiso2avc1mp41");
    let mp4 = [ftyp, boxed(*b"moov", &[])].concat();
    assert_eq!(sniffed(&mp4), Some(SourceFormat::Other));
    assert_eq!(probe(&mp4).format, SourceFormat::Other);
}

/// The kind of the unreadable header `bytes` are reported with.
fn unreadable(bytes: &[u8]) -> HeaderErrorKind {
    let meta = probe(bytes);
    assert_eq!(meta.format, SourceFormat::Other);
    meta.unreadable_header.expect("an unreadable header").kind
}

#[test]
fn malformed_boxes_are_typed_header_errors() {
    let mut truncated = Heif::still(*b"avif", *b"av01", 8, 8).bytes();
    truncated.truncate(truncated.len() - 3);
    assert_eq!(unreadable(&truncated), HeaderErrorKind::Truncated);

    let mut no_ispe = Heif::still(*b"avif", *b"av01", 8, 8);
    no_ispe.items[0].properties.clear();
    assert_eq!(unreadable(&no_ispe.bytes()), HeaderErrorKind::Malformed);

    let mut past_ipco = Heif::still(*b"avif", *b"av01", 8, 8);
    past_ipco.items[0].properties.push(9);
    assert_eq!(unreadable(&past_ipco.bytes()), HeaderErrorKind::Malformed);

    let mut undersized = Heif::still(*b"avif", *b"av01", 8, 8).bytes();
    // The `meta` box claims 4 bytes: less than its own header.
    let meta_at = undersized.windows(4).position(|w| w == b"meta").unwrap() - 4;
    undersized[meta_at..meta_at + 4].copy_from_slice(&4u32.to_be_bytes());
    assert_eq!(unreadable(&undersized), HeaderErrorKind::Malformed);

    let no_meta = [
        boxed(*b"ftyp", b"avif\0\0\0\0avifmif1"),
        boxed(*b"mdat", &[]),
    ]
    .concat();
    assert_eq!(unreadable(&no_meta), HeaderErrorKind::Malformed);

    let mut old_infe = Heif::still(*b"avif", *b"av01", 8, 8).bytes();
    let infe_at = old_infe.windows(4).position(|w| w == b"infe").unwrap();
    old_infe[infe_at + 4] = 1;
    assert_eq!(unreadable(&old_infe), HeaderErrorKind::Unsupported);
}

#[test]
fn a_meta_box_over_the_limit_is_refused() {
    let limit = Limits::DEFAULT.image.max_heif_meta_bytes;
    let padding = full(*b"free", 0, 0, &vec![0; usize::try_from(limit).unwrap()]);
    let mut heif = Heif::still(*b"avif", *b"av01", 8, 8);
    heif.properties.push(padding);
    let error = AssetMeta::probe(&heif.bytes()).unwrap_err();
    assert!(matches!(error, ExecError::DecoderLimit(_)), "{error:?}");
}

#[test]
fn a_flood_of_boxes_is_refused() {
    let ftyp = boxed(*b"ftyp", b"avif\0\0\0\0avifmif1");
    let flood = boxed(*b"free", &[]).repeat(10_000);
    let bytes = [ftyp, flood, Heif::still(*b"avif", *b"av01", 8, 8).bytes()].concat();
    let error = AssetMeta::probe(&bytes).unwrap_err();
    assert!(matches!(error, ExecError::DecoderLimit(_)), "{error:?}");
}
