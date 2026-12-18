//! The asset shapes of the M6-O1 brief, one test each: every image kind
//! (read and decoded by Liberty's own image code), files with and without
//! an extension, an image two documents use, an unreferenced asset, and
//! every asset document field.

use std::collections::BTreeSet;

use liberty_image::encode::SourceFormat;
use liberty_image::exec::{AssetMeta, decode};

use super::corpus::AssetKind;
use super::tests::{corpus, pointed, read};

/// Each image kind the brief lists, read by Liberty's own image prober and
/// decoded by its decoders: what the hosted pipeline must read too.
#[test]
fn corpus_covers_every_image_kind() {
    let probe = |file: &str| {
        let bytes = read(file);
        let meta = AssetMeta::probe(&bytes).expect("a readable header");
        decode(&bytes, meta.format, 1, 1 << 20).expect("decodes");
        meta
    };
    let jpeg = probe("images/exif-rotated.jpg");
    assert_eq!(
        (jpeg.format, jpeg.width, jpeg.height),
        (SourceFormat::Jpeg, 8, 16),
        "rotated by EXIF"
    );
    let png = probe("images/alpha.png");
    assert!(
        png.format == SourceFormat::Png && png.has_alpha,
        "a PNG with alpha"
    );
    let gif = probe("images/animated.gif");
    assert!(
        gif.format == SourceFormat::Gif && gif.animated && gif.frames == 2,
        "an animated GIF"
    );
    let webp = probe("images/lossless.webp");
    assert_eq!(
        (webp.format, webp.width, webp.height),
        (SourceFormat::Webp, 6, 4)
    );
    let svg = AssetMeta::probe(&read("images/vector.svg")).expect("probes");
    assert_eq!(svg.format, SourceFormat::Svg);
}

#[test]
fn corpus_covers_files_with_and_without_an_extension() {
    let corpus = corpus();
    let files: Vec<&str> = corpus
        .assets
        .iter()
        .filter(|asset| AssetKind::of_file(&asset.file).ok() == Some(AssetKind::File))
        .map(|asset| asset.file.as_str())
        .collect();
    let extension = |file: &&str| camino::Utf8Path::new(file).extension().map(str::to_owned);
    let extensions: Vec<Option<String>> = files.iter().map(extension).collect();
    assert!(extensions.contains(&Some("pdf".to_owned())), "no PDF");
    assert!(read("files/document.pdf").starts_with(b"%PDF-"), "the PDF");
    assert!(extensions.contains(&None), "no file without an extension");
}

#[test]
fn corpus_covers_an_image_used_by_two_documents_and_an_unreferenced_asset() {
    let corpus = corpus();
    let pointed = pointed(&corpus);
    let shared = corpus.assets.iter().any(|asset| {
        let users: BTreeSet<&str> = pointed
            .iter()
            .filter(|(_, file)| *file == asset.file)
            .map(|(id, _)| *id)
            .collect();
        asset.file.starts_with("images/") && users.len() >= 2
    });
    assert!(shared, "no image used by two documents");
    let unreferenced = corpus
        .assets
        .iter()
        .any(|asset| pointed.iter().all(|(_, f)| *f != asset.file));
    assert!(unreferenced, "no unreferenced asset");
}

#[test]
fn corpus_covers_every_asset_document_field() {
    let corpus = corpus();
    let has = |field: fn(&super::corpus::Asset) -> bool| corpus.assets.iter().any(field);
    assert!(has(|a| a.label.is_some()), "label");
    assert!(has(|a| a.title.is_some()), "title");
    assert!(has(|a| a.description.is_some()), "description");
    assert!(has(|a| a.credit_line.is_some()), "creditLine");
    assert!(has(|a| a.source.is_some()), "source");
    assert!(has(|a| a.alt_text.is_some()), "altText");
}
