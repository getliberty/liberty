//! Table tests for planning, mirroring the `fit`/`crop`/`rect` semantics of the Sanity docs.

use liberty_image::compat::CompatPolicy;
use liberty_image::params::{Rect, TransformParams};
use liberty_image::plan::{
    PlanError, PlanLimits, Point, Size, TransformPlan, WindowPosition, plan,
};

fn planned(query: &str, width: u32, height: u32) -> TransformPlan {
    let params = TransformParams::parse(query).unwrap();
    plan(
        &params,
        Size::new(width, height),
        PlanLimits::default(),
        &CompatPolicy::default(),
    )
    .unwrap_or_else(|e| panic!("{query}: {e}"))
}

/// Window size and (fixed) position, as plain tuples.
type ExpectedWindow = Option<((u32, u32), Option<(u32, u32)>)>;

/// Expected geometry: window (size, position), resize, canvas, offset.
struct Case {
    query: &'static str,
    window: ExpectedWindow,
    resize: (u32, u32),
    canvas: (u32, u32),
    offset: (u32, u32),
}

const fn case(query: &'static str, resize: (u32, u32)) -> Case {
    Case {
        query,
        window: None,
        resize,
        canvas: resize,
        offset: (0, 0),
    }
}

const fn windowed(
    query: &'static str,
    size: (u32, u32),
    at: (u32, u32),
    resize: (u32, u32),
) -> Case {
    Case {
        query,
        window: Some((size, Some(at))),
        resize,
        canvas: resize,
        offset: (0, 0),
    }
}

const fn canvas(
    query: &'static str,
    resize: (u32, u32),
    canvas: (u32, u32),
    offset: (u32, u32),
) -> Case {
    Case {
        query,
        window: None,
        resize,
        canvas,
        offset,
    }
}

#[test]
fn table_for_4000x3000_source() {
    let cases = [
        case("", (4000, 3000)),
        case("w=800", (800, 600)),
        case("h=300", (400, 300)),
        case("w=800&h=800", (800, 600)),
        case("w=800&h=800&fit=clip", (800, 600)),
        case("w=200&h=600&fit=clip", (200, 150)),
        // Upscaling is the default; `max` prevents it.
        case("w=8000", (8000, 6000)),
        case("w=8000&fit=max", (4000, 3000)),
        case("w=8000&h=100&fit=max", (133, 100)),
        case("w=100&h=100&fit=scale", (100, 100)),
        case("w=100&fit=scale", (100, 75)),
        case("dpr=2&w=400", (800, 600)),
        case("dpr=1.5&w=401", (602, 452)),
        case("or=90&w=300", (300, 400)),
        case("or=270&h=300", (225, 300)),
        case("or=180&w=400", (400, 300)),
        windowed("w=800&h=800&fit=crop", (3000, 3000), (500, 0), (800, 800)),
        windowed(
            "w=800&h=200&fit=crop&crop=top",
            (4000, 1000),
            (0, 0),
            (800, 200),
        ),
        windowed(
            "w=800&h=200&fit=crop&crop=bottom",
            (4000, 1000),
            (0, 2000),
            (800, 200),
        ),
        windowed("w=800&h=200&fit=crop", (4000, 1000), (0, 1000), (800, 200)),
        windowed(
            "w=300&h=300&fit=crop&crop=left",
            (3000, 3000),
            (0, 0),
            (300, 300),
        ),
        windowed(
            "w=300&h=300&fit=crop&crop=right",
            (3000, 3000),
            (1000, 0),
            (300, 300),
        ),
        windowed(
            "w=300&h=300&fit=crop&crop=top,right",
            (3000, 3000),
            (1000, 0),
            (300, 300),
        ),
        windowed(
            "w=300&h=300&fit=crop&crop=focalpoint&fp-x=0.6&fp-y=0.1",
            (3000, 3000),
            (900, 0),
            (300, 300),
        ),
        windowed(
            "w=300&h=300&fit=crop&crop=focalpoint&fp-x=0.95",
            (3000, 3000),
            (1000, 0),
            (300, 300),
        ),
        windowed(
            "w=300&h=300&fit=crop&crop=focalpoint",
            (3000, 3000),
            (500, 0),
            (300, 300),
        ),
        // `min` crops to the aspect ratio but never upscales.
        windowed(
            "w=8000&h=4000&fit=min",
            (4000, 2000),
            (0, 500),
            (4000, 2000),
        ),
        windowed("w=400&h=200&fit=min", (4000, 2000), (0, 500), (400, 200)),
        case("w=8000&fit=min", (4000, 3000)),
        // Bounds only apply with fit=crop.
        case("fit=crop&max-w=500", (500, 375)),
        windowed(
            "w=1000&h=1000&fit=crop&max-h=500",
            (4000, 2000),
            (0, 500),
            (1000, 500),
        ),
        case("w=1000&max-w=500", (1000, 750)),
        canvas("w=800&h=800&fit=fill", (800, 600), (800, 800), (0, 100)),
        canvas(
            "w=800&h=800&fit=fill&crop=top",
            (800, 600),
            (800, 800),
            (0, 0),
        ),
        canvas(
            "w=800&h=800&fit=fill&crop=bottom",
            (800, 600),
            (800, 800),
            (0, 200),
        ),
        canvas(
            "w=8000&h=8000&fit=fillmax",
            (4000, 3000),
            (8000, 8000),
            (2000, 2500),
        ),
        canvas("w=800&h=800&fit=fillmax", (800, 600), (800, 800), (0, 100)),
        canvas(
            "w=200&h=200&fit=fill&pad=10",
            (180, 135),
            (200, 200),
            (10, 32),
        ),
        canvas("pad=10", (4000, 3000), (4020, 3020), (10, 10)),
        canvas("w=400&pad=10&dpr=2", (760, 570), (800, 610), (20, 20)),
        // Output is clamped to 8192 on the longest side.
        case("w=20000", (8192, 6144)),
        canvas("pad=10000", (1365, 1024), (8192, 7851), (3413, 3413)),
    ];
    for c in cases {
        let p = planned(c.query, 4000, 3000);
        let window = p.window.map(|w| {
            let at = match w.position {
                WindowPosition::At(Point { x, y }) => Some((x, y)),
                WindowPosition::Entropy => None,
            };
            ((w.size.width, w.size.height), at)
        });
        let actual = (
            window,
            (p.resize.width, p.resize.height),
            (p.canvas.width, p.canvas.height),
            (p.offset.x, p.offset.y),
        );
        let expected = (c.window, c.resize, c.canvas, c.offset);
        assert_eq!(
            actual, expected,
            "(window, resize, canvas, offset) for `{}`",
            c.query
        );
    }
}

#[test]
fn rect_selects_region_before_fitting() {
    let p = planned("rect=100,100,1000,500&w=500", 4000, 3000);
    assert_eq!(
        p.source,
        Rect {
            left: 100,
            top: 100,
            width: 1000,
            height: 500
        }
    );
    assert_eq!(p.resize, Size::new(500, 250));

    // Studio/image-url style: hotspot-derived rect plus an exact box.
    let p = planned("rect=500,0,3000,3000&w=300&h=300", 4000, 3000);
    assert_eq!(p.window, None);
    assert_eq!(p.resize, Size::new(300, 300));
}

#[test]
fn rect_is_clipped_to_the_image() {
    let p = planned("rect=3900,2900,500,500", 4000, 3000);
    assert_eq!(p.source, Rect::parse("3900,2900,100,100").unwrap());
    assert_eq!(p.resize, Size::new(100, 100));
}

#[test]
fn rect_outside_image_is_an_error() {
    let params = TransformParams::parse("rect=5000,0,10,10").unwrap();
    assert_eq!(
        plan(
            &params,
            Size::new(4000, 3000),
            PlanLimits::default(),
            &CompatPolicy::default()
        ),
        Err(PlanError::RectOutsideImage {
            width: 4000,
            height: 3000
        })
    );
    let empty = plan(
        &TransformParams::default(),
        Size::new(0, 10),
        PlanLimits::default(),
        &CompatPolicy::default(),
    );
    assert_eq!(empty, Err(PlanError::EmptySource));
}

#[test]
fn entropy_defers_the_window_position() {
    let p = planned("w=100&h=100&fit=crop&crop=entropy", 4000, 3000);
    let window = p.window.unwrap();
    assert_eq!(window.size, Size::new(3000, 3000));
    assert_eq!(window.position, WindowPosition::Entropy);
}

#[test]
fn effects_and_identity() {
    assert!(planned("", 640, 480).is_identity(640, 480));
    assert!(planned("w=640", 640, 480).is_identity(640, 480));
    assert!(planned("fm=png&q=50&auto=format&dl=x", 640, 480).is_identity(640, 480));
    assert!(!planned("w=320", 640, 480).is_identity(640, 480));
    assert!(!planned("flip=h", 640, 480).is_identity(640, 480));
    assert!(!planned("bg=fff", 640, 480).is_identity(640, 480));
    assert_eq!(planned("cs=b-w", 10, 10).effects.saturation, Some(-100));
    assert_eq!(planned("sat=0", 10, 10).effects.saturation, None);
    assert!(planned("sat=0&cs=srgb", 10, 10).is_identity(10, 10));
    let p = planned("blur=20&sharp=5&invert=true", 10, 10);
    assert_eq!(
        (p.effects.blur, p.effects.sharpen, p.effects.invert),
        (Some(20), Some(5), true)
    );
}

#[test]
fn planning_is_deterministic() {
    let query = "w=333&h=777&fit=crop&crop=focalpoint&fp-x=0.123&fp-y=0.987&dpr=1.7&pad=3";
    assert_eq!(planned(query, 1234, 5678), planned(query, 1234, 5678));
}
