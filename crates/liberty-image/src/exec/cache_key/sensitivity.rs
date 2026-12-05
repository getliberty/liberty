//! Every input of a request changes its cache key, and nothing else does.

use std::collections::HashSet;

use bytes::Bytes;
use liberty_core::{Sha1Hex, Sha256Hex};

use super::key::cache_key;
use super::tests::{ASSET, key_of, options, plan, render, render_as};
use crate::encode::OutputFormat;
use crate::exec::{Action, ExecOptions};
use crate::params::Rotation;
use crate::plan::{ColorMode, PlanLimits, Point, Size, TransformPlan, WindowPosition};

/// One change to the fixture plan, named after the field it touches.
type PlanEdit = (&'static str, fn(&mut TransformPlan));

/// Each edit changes exactly one field (or one part of an optional field) of [`plan`].
const PLAN_EDITS: [PlanEdit; 24] = [
    ("source.left", |p| p.source.left = 2),
    ("source.top", |p| p.source.top = 3),
    ("source.width", |p| p.source.width = 301),
    ("source.height", |p| p.source.height = 201),
    ("rotation", |p| p.rotation = Rotation::Cw180),
    ("flip.horizontal", |p| p.flip.horizontal = false),
    ("flip.vertical", |p| p.flip.vertical = true),
    ("flip_first", |p| p.flip_first = true),
    ("window", |p| p.window = None),
    ("window.entropy", |p| {
        edit_some(&mut p.window, |w| w.position = WindowPosition::Entropy);
    }),
    ("window.size", |p| {
        edit_some(&mut p.window, |w| w.size = Size::new(101, 80));
    }),
    ("window.at", |p| {
        edit_some(&mut p.window, |w| {
            w.position = WindowPosition::At(Point { x: 4, y: 4 });
        });
    }),
    ("resize", |p| p.resize = Size::new(51, 40)),
    ("canvas", |p| p.canvas = Size::new(60, 51)),
    ("offset", |p| p.offset = Point { x: 5, y: 7 }),
    ("fill", |p| p.fill = None),
    ("fill.a", |p| edit_some(&mut p.fill, |c| c.a = 5)),
    ("background", |p| p.background = None),
    ("background.r", |p| {
        edit_some(&mut p.background, |c| c.r = 6);
    }),
    ("effects.blur", |p| p.effects.blur = Some(8)),
    ("effects.sharpen", |p| p.effects.sharpen = None),
    ("effects.invert", |p| p.effects.invert = false),
    ("effects.saturation", |p| p.effects.saturation = Some(11)),
    ("color", |p| p.color = ColorMode::Srgb),
];

/// Applies `edit` to a field the fixture sets; a `None` there is a broken fixture.
fn edit_some<T>(field: &mut Option<T>, edit: impl FnOnce(&mut T)) {
    edit(
        field
            .as_mut()
            .expect("the fixture plan sets every optional field"),
    );
}

#[test]
fn equal_requests_share_a_key_and_any_change_makes_a_new_one() {
    let base = plan();
    assert_eq!(key_of(&render(&base)), key_of(&render(&plan())));

    let mut seen = vec![("base", key_of(&render(&base)))];
    for (name, edit) in PLAN_EDITS {
        let mut changed = base;
        edit(&mut changed);
        seen.push((name, key_of(&render(&changed))));
    }
    for (index, (name, key)) in seen.iter().enumerate() {
        for (other, other_key) in &seen[index + 1..] {
            assert_ne!(key, other_key, "{name} collides with {other}");
        }
    }
}

/// The key of the fixture render under `options` changed by `edit`.
fn key_with_options(edit: impl FnOnce(&mut ExecOptions)) -> Sha256Hex {
    let mut changed = options();
    edit(&mut changed);
    cache_key(&ASSET, &render(&plan()), &changed)
}

#[test]
fn every_other_input_is_part_of_the_key() {
    let plan = plan();
    let progressive = OutputFormat::Jpeg { progressive: true };
    let variant =
        |format, quality, shrink, still| key_of(&render_as(plan, format, quality, shrink, still));
    let all = [
        key_of(&render(&plan)),
        cache_key(&Sha1Hex::from_bytes([0xac; 20]), &render(&plan), &options()),
        key_with_options(|o| {
            o.limits = PlanLimits {
                max_dimension: 4096,
                ..PlanLimits::default()
            };
        }),
        key_with_options(|o| {
            o.limits = PlanLimits {
                max_pixels: 1,
                ..PlanLimits::default()
            };
        }),
        key_with_options(|o| o.max_input_pixels = 999_999),
        variant(progressive, Some(81), 2, false),
        variant(progressive, None, 2, false),
        variant(
            OutputFormat::Jpeg { progressive: false },
            Some(80),
            2,
            false,
        ),
        variant(OutputFormat::Webp, Some(80), 2, false),
        variant(progressive, Some(80), 4, false),
        variant(progressive, Some(80), 2, true),
        key_of(&Action::Passthrough),
        key_of(&Action::Describe(Bytes::new())),
    ];
    let unique: HashSet<_> = all.iter().collect();
    assert_eq!(unique.len(), all.len());
}
