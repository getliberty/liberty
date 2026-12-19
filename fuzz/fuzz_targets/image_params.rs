//! The transform parameter parser never panics on any query string, under
//! the lenient and the strict policy, and whatever it accepts plans within
//! `PlanLimits` (output size and effect cost) for any source size.
//!
//! Run: `cargo fuzz run image_params -- -timeout=5`.
#![no_main]

use arbitrary::Arbitrary;
use liberty_image::compat::CompatPolicy;
use liberty_image::params::TransformParams;
use liberty_image::plan::{PlanLimits, Size, plan};

#[derive(Debug, Arbitrary)]
struct Input<'a> {
    query: &'a str,
    source_width: u32,
    source_height: u32,
    strict: bool,
}

libfuzzer_sys::fuzz_target!(|input: Input<'_>| {
    let policy = if input.strict {
        CompatPolicy::strict()
    } else {
        CompatPolicy::default()
    };
    let Ok(params) = TransformParams::parse_with(input.query, &policy) else {
        // A refused query is a typed `ParamError`: the outcome under test is
        // only that parsing returns.
        return;
    };
    let source = Size::new(input.source_width, input.source_height);
    let limits = PlanLimits::default();
    let Ok(plan) = plan(&params, source, limits, &policy) else {
        // A typed `PlanError` (empty source, rect outside, effect over budget).
        return;
    };
    let canvas = plan.canvas;
    assert!(
        canvas.width <= limits.max_dimension && canvas.height <= limits.max_dimension,
        "{:?}: canvas {canvas:?}",
        input.query
    );
    assert!(
        u64::from(canvas.width) * u64::from(canvas.height) <= limits.max_pixels,
        "{:?}: canvas {canvas:?}",
        input.query
    );
    assert!(
        plan.resize.width <= canvas.width && plan.resize.height <= canvas.height,
        "{:?}: {plan:?}",
        input.query
    );
    assert!(
        plan.effects.cost(plan.resize) <= limits.max_effect_cost,
        "{:?}: effects over the cost budget: {plan:?}",
        input.query
    );
});
