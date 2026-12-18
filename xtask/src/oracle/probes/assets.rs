//! Assets and the image CDN: an uploaded image and how the CDN treats an
//! out-of-range focal point (`fp-x`/`fp-y` above 1.0, which
//! `@sanity/image-url` emits unchecked).

use serde_json::json;

use super::steps::{ACTIONS_VERSION, ASSETS_VERSION, mutate};
use crate::oracle::probe::{Host, Http, Probe, Scratch, Upload, UploadRoot};

pub(super) fn probes() -> Vec<Probe> {
    vec![cdn_focal_point()]
}

/// A patterned (gradient checkerboard) 400×200 JPEG, so a crop that moves
/// changes the output bytes.
const INPUT: &str = "focal-400x200.jpg";

/// The uploaded image on the CDN; `<asset:1>` is learnt from the upload.
const IMAGE: &str = "/images/<projectId>/<dataset>/<asset:1>-400x200.jpg";

/// `GET` of the image with `query`, anonymous as browsers fetch it.
fn image(query: &[(&str, &str)]) -> Http {
    query.iter().fold(
        Http::get(Host::Cdn, IMAGE).anonymous(),
        |step, (name, value)| step.query(name, value),
    )
}

fn cdn_focal_point() -> Probe {
    let size = [("w", "100"), ("h", "80")];
    let crop = [("fit", "crop"), ("crop", "focalpoint")];
    let fp = |x, y| [("fp-x", x), ("fp-y", y)];
    let with = |parts: &[&[(&'static str, &'static str)]]| image(&parts.concat());
    Probe {
        name: "cdn-focal-point",
        settles: "image-url `builder > all params 1`, `skips hotspot/crop if focal point specified 1`; \
                  image CDN fixture `fp-out-of-range` (docs/research/image-cdn-fixtures.md)",
        scratch: Scratch::Dataset,
        steps: vec![
            Http::upload(
                Host::Project,
                &format!("/{ASSETS_VERSION}/assets/images/<dataset>"),
                Upload::new(UploadRoot::Inputs, INPUT, "image/jpeg"),
            )
            .note("setup: upload the patterned 400x200 JPEG")
            .setup(),
            with(&[&fp("10", "20"), &size])
                .note("fp-x=10&fp-y=20: out of range, as image-url emits it"),
            with(&[&fp("1", "1"), &size]).note("fp-x=1&fp-y=1: the clamped value"),
            with(&[&size]).note("no focal point"),
            with(&[&fp("10", "20"), &size, &crop]).note(
                "out of range with fit=crop&crop=focalpoint, where the focal point moves the crop",
            ),
            with(&[&fp("1", "1"), &size, &crop]).note("fp 1,1 with fit=crop&crop=focalpoint"),
            with(&[&fp("0.5", "0.5"), &size, &crop])
                .note("fp 0.5,0.5 (the centre) with fit=crop&crop=focalpoint"),
            mutate(
                ACTIONS_VERSION,
                json!({"mutations": [{"delete": {"id": "image-<asset:1>-400x200-jpg"}}]}),
            )
            .note("delete the asset (the scratch dataset goes too)")
            .teardown(),
        ],
    }
}
