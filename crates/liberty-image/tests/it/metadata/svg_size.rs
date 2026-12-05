//! SVG intrinsic size.

use std::fmt::Write as _;

use liberty_image::metadata::{SvgSize, SvgSizeError, svg_size};

fn size(svg: &str) -> Result<SvgSize, SvgSizeError> {
    svg_size(svg.as_bytes())
}

#[expect(
    clippy::unnecessary_wraps,
    reason = "the expected value is compared with a `Result`"
)]
fn px(width: u32, height: u32) -> Result<SvgSize, SvgSizeError> {
    Ok(SvgSize { width, height })
}

#[test]
fn svg_size_from_width_height() {
    assert_eq!(
        size(r#"<svg xmlns="http://www.w3.org/2000/svg" width="120" height="80"></svg>"#),
        px(120, 80)
    );
    assert_eq!(size(r#"<svg width="64px" height="32.4px"/>"#), px(64, 32));
    assert_eq!(size(r#"<svg width="1in" height="3pc"/>"#), px(96, 48));
    assert_eq!(size(r#"<svg width="1.5e2" height="1e1"/>"#), px(150, 10));
}

#[test]
fn svg_size_from_viewbox_when_no_width() {
    assert_eq!(size(r#"<svg viewBox="0 0 300 150"/>"#), px(300, 150));
    assert_eq!(size(r#"<svg viewBox="-5,-5,40.5,20"/>"#), px(41, 20));
    // One side given: the other keeps the viewBox aspect ratio.
    assert_eq!(
        size(r#"<svg width="600" viewBox="0 0 300 150"/>"#),
        px(600, 300)
    );
    assert_eq!(
        size(r#"<svg height="50" viewBox="0 0 300 150"/>"#),
        px(100, 50)
    );
    // Relative sides fall back to the viewBox.
    assert_eq!(
        size(r#"<svg width="100%" height="100%" viewBox="0 0 24 24"/>"#),
        px(24, 24)
    );
}

#[test]
fn svg_with_percent_or_missing_size_is_typed_error() {
    assert_eq!(
        size(r#"<svg width="100%" height="100%"/>"#),
        Err(SvgSizeError::NoIntrinsicSize)
    );
    assert_eq!(size("<svg/>"), Err(SvgSizeError::NoIntrinsicSize));
    assert_eq!(
        size(r#"<svg width="2em" height="1ex"/>"#),
        Err(SvgSizeError::NoIntrinsicSize)
    );
    assert_eq!(
        size(r#"<svg width="abc" height="10"/>"#),
        Err(SvgSizeError::BadLength { attribute: "width" })
    );
    assert_eq!(
        size(r#"<svg width="10furlong" height="10"/>"#),
        Err(SvgSizeError::BadLength { attribute: "width" })
    );
    assert_eq!(
        size(r#"<svg viewBox="0 0 0 10"/>"#),
        Err(SvgSizeError::BadViewBox)
    );
    assert_eq!(
        size(r#"<svg viewBox="0 0 10"/>"#),
        Err(SvgSizeError::BadViewBox)
    );
    assert_eq!(
        size(r#"<svg width="0" height="10"/>"#),
        Err(SvgSizeError::OutOfRange)
    );
    assert_eq!(
        size(r#"<svg width="9999999999999" height="10"/>"#),
        Err(SvgSizeError::OutOfRange)
    );
}

#[test]
fn svg_root_must_be_the_first_element() {
    assert_eq!(
        size("<html width='1' height='1'/>"),
        Err(SvgSizeError::NotSvg)
    );
    assert_eq!(size(""), Err(SvgSizeError::NoRootElement));
    assert_eq!(
        size("<?xml version=\"1.0\"?>"),
        Err(SvgSizeError::NoRootElement)
    );
    // A nested <svg> after another root never counts.
    assert_eq!(
        size(r#"<g><svg width="1" height="1"/></g>"#),
        Err(SvgSizeError::NotSvg)
    );
    // Prolog, comment and a namespace prefix are fine.
    assert_eq!(
        size(
            "<?xml version=\"1.0\"?><!-- hi --><svg:svg xmlns:svg=\"x\" width=\"5\" height=\"6\"/>"
        ),
        px(5, 6)
    );
}

/// The classic exponential entity chain: ten levels of ten references each.
fn billion_laughs_doctype() -> String {
    let mut doctype = String::from("<!DOCTYPE lolz [<!ENTITY lol0 \"lol\">");
    for level in 1..=9 {
        let refs = format!("&lol{};", level - 1).repeat(10);
        write!(doctype, "<!ENTITY lol{level} \"{refs}\">").unwrap();
    }
    doctype.push_str("]>");
    doctype
}

#[test]
fn svg_reader_never_resolves_entities() {
    // There is no clock here (I/O-free crate): an expansion of 10^9 references
    // would not finish, so a regression hangs this test and the runner's
    // timeout fails it.
    let doctype = billion_laughs_doctype();

    // Entities in the DOCTYPE are skipped, not expanded: the size still reads.
    let svg = format!("<?xml version=\"1.0\"?>{doctype}<svg width=\"10\" height=\"20\"/>");
    assert_eq!(size(&svg), px(10, 20));

    // An entity reference in an attribute is raw text, not a number.
    let svg = format!("{doctype}<svg width=\"&lol9;\" height=\"20\"/>");
    assert_eq!(
        size(&svg),
        Err(SvgSizeError::BadLength { attribute: "width" })
    );

    // A DOCTYPE that eats the whole window is refused at the window, and
    // nothing past it is read.
    let flood = format!(
        "<!DOCTYPE x [{}]><svg width=\"1\" height=\"1\"/>",
        "<!ENTITY a \"aaaaaaaaaaaaaaaaaaaaaaaa\">".repeat(3000)
    );
    assert!(flood.len() > 64 * 1024);
    assert_eq!(size(&flood), Err(SvgSizeError::WindowExceeded));
}

#[test]
fn svg_root_tag_past_the_window_is_refused_not_guessed() {
    let padding = " ".repeat(70_000);
    let svg = format!("<!--{padding}--><svg width=\"1\" height=\"1\"/>");
    assert_eq!(size(&svg), Err(SvgSizeError::WindowExceeded));
}

proptest::proptest! {
    /// Arbitrary bytes never panic, and a successful size is at least 1x1.
    #[test]
    fn arbitrary_bytes_never_panic(bytes in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..512)) {
        if let Ok(found) = svg_size(&bytes) {
            proptest::prop_assert!(found.width >= 1 && found.height >= 1);
        }
    }

    /// Attribute soup on a real root element: no panic, sizes at least 1x1.
    #[test]
    fn arbitrary_root_attributes_never_panic(
        width in "[-0-9a-z.%e+ ]{0,12}",
        height in "[-0-9a-z.%e+ ]{0,12}",
        view_box in "[-0-9., ]{0,24}",
    ) {
        let svg = format!("<svg width=\"{width}\" height=\"{height}\" viewBox=\"{view_box}\"/>");
        if let Ok(found) = size(&svg) {
            proptest::prop_assert!(found.width >= 1 && found.height >= 1);
        }
    }

    /// Bytes past the 64 KiB window never change the answer: only the window is read.
    #[test]
    fn nothing_past_the_window_is_read(
        tail_a in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..64),
        tail_b in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..64),
    ) {
        let mut head = b"<svg width=\"3\" height=\"4\">".to_vec();
        head.resize(64 * 1024, b' ');
        let (mut a, mut b) = (head.clone(), head);
        a.extend(tail_a);
        b.extend(tail_b);
        proptest::prop_assert_eq!(svg_size(&a), svg_size(&b));
    }
}
