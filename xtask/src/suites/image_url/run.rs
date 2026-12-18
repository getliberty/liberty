//! The [`Suite`] implementation of the `image-url` suite.

use std::time::Instant;

use super::discover::{SUITE_ID, UrlCase, cases};
use super::judge::{judge, split};
use crate::expectations::unpassable_reason;
use crate::report::{CaseId, CaseResult, CaseTiming, Stage};
use crate::suites::client_unit::milestone::Feature;
use crate::suites::{Discovery, Filter, RunContext, Suite, SuiteRun};
use liberty_image::compat::CompatPolicy;
use liberty_image::params::{ParamError, TransformParams};

/// The crate a failing case most likely points at.
const HINT_CRATE: &str = "liberty-image";

/// Oracle fixture recording the hosted CDN's 400 refusal of out-of-range
/// focal-point parameters (`fp-x=10&fp-y=20`).
const FOCAL_POINT_FIXTURE: &str = "cdn-focal-point";

/// `@sanity/image-url`'s expected URL outputs, read by `liberty-image`
/// in strict mode (see `judge.rs` for when a case passes).
#[derive(Clone, Copy, Debug)]
pub struct ImageUrl;

impl Suite for ImageUrl {
    fn id(&self) -> &'static str {
        SUITE_ID
    }

    fn stage(&self) -> Stage {
        Stage::Conformance
    }

    fn discover(&self, ctx: &RunContext) -> anyhow::Result<Discovery> {
        Ok(discovery(&cases(&ctx.checkout(SUITE_ID)?)?))
    }

    fn discover_and_run(
        &self,
        ctx: &RunContext,
        filter: &Filter,
    ) -> anyhow::Result<(Discovery, SuiteRun)> {
        let cases = cases(&ctx.checkout(SUITE_ID)?)?;
        let (results, timings): (Vec<_>, Vec<_>) = cases
            .iter()
            .filter(|case| filter.selects(&case.id, &case.name))
            .map(result)
            .unzip();
        Ok((
            discovery(&cases),
            SuiteRun {
                results,
                timings,
                ..SuiteRun::default()
            },
        ))
    }

    fn seed_reasons(
        &self,
        ctx: &RunContext,
        failing: &[CaseId],
    ) -> anyhow::Result<Option<Vec<String>>> {
        let cases = cases(&ctx.checkout(SUITE_ID)?)?;
        failing
            .iter()
            .map(|id| {
                // `cases` is sorted by id.
                let Ok(at) = cases.binary_search_by(|case| case.id.cmp(id)) else {
                    anyhow::bail!("{id} is not an expected URL of the checkout");
                };
                Ok(seed_reason(&cases[at].expected))
            })
            .collect::<anyhow::Result<Vec<_>>>()
            .map(Some)
    }
}

/// The expectation reason for a failing expected URL: `unpassable: cdn-focal-point`
/// when the served CDN refuses the URL (a parameter out of range, as the hosted
/// CDN refuses `fp-x=10`; oracle fixture `cdn-focal-point`), otherwise its
/// feature's milestone.
fn seed_reason(expected: &str) -> String {
    let query = split(expected).1;
    match TransformParams::parse_with(query, &CompatPolicy::default()) {
        Err(ParamError::OutOfRange {
            param: "fp-x" | "fp-y",
            ..
        }) => unpassable_reason(FOCAL_POINT_FIXTURE),
        _ => feature(expected).milestone().reason(),
    }
}

/// The feature an expected URL exercises, from the shape of its path
/// (`@sanity/image-url`'s `urlForImage.ts`): a Canvas or Media Library
/// asset, else a dataset asset (a bare query string included).
fn feature(expected: &str) -> Feature {
    match split(expected).0 {
        Some(path) if path.starts_with("/images/canvases/") => Feature::Canvases,
        Some(path) if path.starts_with("/media-libraries/") => Feature::MediaLibrary,
        _ => Feature::Assets,
    }
}

fn discovery(cases: &[UrlCase]) -> Discovery {
    Discovery::Pinned(cases.iter().map(|case| case.id.clone()).collect())
}

fn result(case: &UrlCase) -> (CaseResult, CaseTiming) {
    let started = Instant::now();
    let outcome = judge(&case.expected);
    let timing = CaseTiming::new(case.id.clone(), started.elapsed());
    let result = CaseResult {
        input: Some(case.expected.clone()),
        hint_crate: Some(HINT_CRATE.to_owned()),
        ..CaseResult::new(case.id.clone(), case.name.clone(), outcome)
    };
    (result, timing)
}

#[cfg(test)]
mod tests {
    use super::{FOCAL_POINT_FIXTURE, feature, result, seed_reason};
    use crate::report::{CaseId, Outcome, SuiteId};
    use crate::suites::client_unit::milestone::Feature;
    use crate::suites::image_url::discover::{SUITE_ID, UrlCase};

    #[test]
    fn result_captures_case_timing_for_pass_and_fail() {
        let ok = UrlCase {
            id: CaseId::new(SuiteId::new(SUITE_ID), "a.ts::ok"),
            name: "a.ts::ok".to_owned(),
            expected: "https://cdn.example/images/p1/production/abc-20x10.png?w=10".to_owned(),
        };
        let (res, timing) = result(&ok);
        assert!(matches!(res.outcome, Outcome::Pass));
        assert_eq!(timing.id, ok.id);

        let bad = UrlCase {
            id: CaseId::new(SuiteId::new(SUITE_ID), "a.ts::bad"),
            name: "a.ts::bad".to_owned(),
            expected: "https://cdn.example/images/p1/production/abc-20x10.png?unknown=1".to_owned(),
        };
        let (res, timing) = result(&bad);
        assert!(matches!(res.outcome, Outcome::Fail { .. }));
        assert_eq!(timing.id, bad.id);
    }

    #[test]
    fn a_url_the_served_cdn_refuses_is_unpassable() {
        let path = "https://cdn.example/images/p1/production/abc-20x10.png";
        let refused = format!("{path}?fp-x=10&fp-y=20&w=10");
        let served = format!("{path}?fp-x=1&fp-y=0&w=10");
        assert_eq!(seed_reason(&refused), "unpassable: cdn-focal-point");
        assert_eq!(seed_reason("fp-y=1.5"), "unpassable: cdn-focal-point");
        assert_eq!(seed_reason(&served), "milestone: M4");
        // Only the policy's refusals count: `q=101` is clamped, so served.
        assert_eq!(seed_reason(&format!("{path}?q=101")), "milestone: M4");
        let oracle = crate::workspace::root()
            .unwrap()
            .join(crate::oracle::fixture::DIR)
            .join(format!("{FOCAL_POINT_FIXTURE}.json"));
        assert!(oracle.is_file(), "{oracle} is missing");
    }

    #[test]
    fn a_case_takes_the_feature_of_its_expected_url_path() {
        let cdn = "https://cdn.example";
        let canvas = format!("{cdn}/images/canvases/c1/abc-20x10.png");
        let library = format!("{cdn}/media-libraries/l1/images/abc-20x10.png?w=2");
        let dataset = format!("{cdn}/images/p1/production/abc-20x10.png");
        assert_eq!(feature(&canvas), Feature::Canvases);
        assert_eq!(feature(&library), Feature::MediaLibrary);
        assert_eq!(feature(&dataset), Feature::Assets);
        assert_eq!(feature("fp-x=0.5&w=10"), Feature::Assets);
    }
}
