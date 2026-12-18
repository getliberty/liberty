//! [`FILES`]: every generated corpus asset, by its path below the corpus
//! directory, and the shape each one covers; [`DOCUMENTS`]: the generated
//! documents file.

use std::fmt::Write as _;

use super::{gif, jpeg, png, webp};

/// A generator of one asset's bytes.
pub(crate) type Generate = fn() -> anyhow::Result<Vec<u8>>;

/// Every generated asset: its path below the corpus directory and its bytes.
pub(crate) const FILES: [(&str, Generate); 8] = [
    ("images/exif-rotated.jpg", exif_rotated),
    ("images/alpha.png", alpha),
    ("images/unreferenced.png", unreferenced),
    ("images/animated.gif", animated),
    ("images/lossless.webp", lossless),
    ("images/vector.svg", || Ok(vector())),
    ("files/document.pdf", document),
    ("files/no-extension", || Ok(no_extension())),
];

/// The generated documents file below the corpus directory.
pub(crate) const BIG_DOCUMENT: &str = "big-document.ndjson";

/// Every generated documents file: its path below the corpus directory and
/// its bytes.
pub(crate) const DOCUMENTS: [(&str, Generate); 1] = [(BIG_DOCUMENT, || Ok(big_document()))];

/// The padding of the corpus's largest document, in bytes: near the hosted
/// mutation cap of 4 MB per mutation.
pub(crate) const BIG_DOCUMENT_PADDING_BYTES: usize = 3_500_000;

/// One document whose padding is [`BIG_DOCUMENT_PADDING_BYTES`] of a
/// repeated sentence: ASCII, so its JSON needs no escape.
fn big_document() -> Vec<u8> {
    const UNIT: &str = "liberty migration corpus padding.. ";
    let padding: String = UNIT
        .chars()
        .cycle()
        .take(BIG_DOCUMENT_PADDING_BYTES)
        .collect();
    format!(
        "{{\"_id\":\"big-document\",\"_type\":\"article\",\
         \"title\":\"A document near the hosted mutation cap\",\"padding\":\"{padding}\"}}\n"
    )
    .into_bytes()
}

/// 16×8, Exif orientation 6: displayed 8×16.
fn exif_rotated() -> anyhow::Result<Vec<u8>> {
    jpeg::encode(16, 8, 6)
}

/// 4×4 RGBA, alpha falling from opaque to transparent along the row.
fn alpha() -> anyhow::Result<Vec<u8>> {
    let pixels: Vec<u8> = (0..16u8)
        .flat_map(|at| [200, 40 + at * 10, 90, 255 - (at % 4) * 85])
        .collect();
    png::encode(4, 4, 4, &pixels)
}

/// 3×3 opaque RGB: the asset no document references.
fn unreferenced() -> anyhow::Result<Vec<u8>> {
    let pixels: Vec<u8> = (0..9u8)
        .flat_map(|at| [at * 28, 128, 255 - at * 28])
        .collect();
    png::encode(3, 3, 3, &pixels)
}

/// 4×4, two frames (orange, then blue), 0.1 s each.
fn animated() -> anyhow::Result<Vec<u8>> {
    gif::encode((4, 4), [[255, 140, 0], [30, 144, 255]], &[0, 1], 10)
}

/// 6×4, one translucent colour.
fn lossless() -> anyhow::Result<Vec<u8>> {
    webp::encode(6, 4, [200, 30, 144, 255])
}

/// An SVG with a script element: what a hosted sanitizer would rewrite, so
/// the recording shows whether the served bytes still hash to the asset id
/// (M6 Q5).
fn vector() -> Vec<u8> {
    concat!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"8\" height=\"4\" viewBox=\"0 0 8 4\">",
        "<title>Liberty migration corpus</title>",
        "<script>/* a sanitizer probe: never run */</script>",
        "<rect width=\"8\" height=\"4\" fill=\"#1e90ff\"/>",
        "</svg>\n"
    )
    .as_bytes()
    .to_vec()
}

/// A one-page PDF, its cross-reference offsets computed.
fn document() -> anyhow::Result<Vec<u8>> {
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 72 72] >>",
    ];
    let mut pdf = String::from("%PDF-1.4\n");
    let mut offsets = Vec::new();
    for (at, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        writeln!(pdf, "{} 0 obj\n{object}\nendobj", at + 1)?;
    }
    let xref = pdf.len();
    writeln!(pdf, "xref\n0 {}\n0000000000 65535 f ", objects.len() + 1)?;
    for offset in offsets {
        writeln!(pdf, "{offset:010} 00000 n ")?;
    }
    writeln!(
        pdf,
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF",
        objects.len() + 1
    )?;
    Ok(pdf.into_bytes())
}

/// Bytes with no recognisable type, uploaded without a file extension.
fn no_extension() -> Vec<u8> {
    let mut bytes = b"Liberty migration corpus: a file without an extension.\n".to_vec();
    bytes.extend(0..=15u8);
    bytes
}
