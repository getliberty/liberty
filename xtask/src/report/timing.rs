//! How long each case ran: `<target>/verify/reports/timings.json`. Kept out
//! of the stage reports and `summary.json`, so those stay identical between
//! runs with the same outcomes; wall-clock time never is.

use std::time::Duration;

use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize};

use super::{CaseId, Stage};

/// How many of the slowest cases a stage's timing lists first.
pub const SLOWEST: usize = 20;

/// The wall-clock time of one case, as its runner measured it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CaseTiming {
    pub id: CaseId,
    /// Microseconds: most in-process cases take well under a millisecond.
    pub micros: u64,
}

impl CaseTiming {
    pub fn new(id: CaseId, elapsed: Duration) -> Self {
        // Saturates: no case runs 584 thousand years.
        let micros = elapsed
            .as_secs()
            .saturating_mul(1_000_000)
            .saturating_add(u64::from(elapsed.subsec_micros()));
        Self { id, micros }
    }
}

/// One stage's line in `timings.json`.
#[derive(Debug, Serialize)]
pub struct StageTimings<'a> {
    pub stage: Stage,
    /// Sum over the cases (CPU-ish time: cases may run in parallel).
    pub total_micros: u64,
    /// The [`SLOWEST`] slowest cases, slowest first; ties by id.
    pub slowest: Vec<&'a CaseTiming>,
    /// Every timed case, in report order.
    pub cases: &'a [CaseTiming],
}

impl<'a> StageTimings<'a> {
    pub fn new(stage: Stage, cases: &'a [CaseTiming]) -> Self {
        Self {
            stage,
            total_micros: cases.iter().map(|c| c.micros).sum(),
            slowest: slowest(cases, SLOWEST),
            cases,
        }
    }
}

/// The `n` slowest of `cases`, slowest first, ties by id. `O(m log m)`.
pub fn slowest(cases: &[CaseTiming], n: usize) -> Vec<&CaseTiming> {
    let mut sorted: Vec<&CaseTiming> = cases.iter().collect();
    sorted.sort_unstable_by(|a, b| b.micros.cmp(&a.micros).then_with(|| a.id.cmp(&b.id)));
    sorted.truncate(n);
    sorted
}

/// Deserializes an optional millisecond count (`f64`, e.g. from vitest or
/// Playwright JSON reports) into a [`Duration`]. Fails loudly on negative,
/// NaN, infinite, or overflowing values.
pub(crate) fn deserialize_opt_millis<'de, D>(de: D) -> Result<Option<Duration>, D::Error>
where
    D: Deserializer<'de>,
{
    let Some(ms) = Option::<f64>::deserialize(de)? else {
        return Ok(None);
    };
    Duration::try_from_secs_f64(ms / 1000.0)
        .map(Some)
        .map_err(|err| D::Error::custom(format!("invalid duration in milliseconds ({ms}): {err}")))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use serde::Deserialize;

    use super::{CaseTiming, deserialize_opt_millis, slowest};
    use crate::report::{CaseId, SuiteId};

    #[derive(Debug, Deserialize)]
    struct Sample {
        #[serde(default, deserialize_with = "deserialize_opt_millis")]
        duration: Option<Duration>,
    }

    fn timing(local: &str, millis: u64) -> CaseTiming {
        let id = CaseId::new(SuiteId::new("s"), local);
        CaseTiming::new(id, Duration::from_millis(millis))
    }

    #[test]
    fn slowest_come_first_with_ties_broken_by_id() {
        let cases = [
            timing("a", 1),
            timing("c", 5),
            timing("b", 5),
            timing("d", 2),
        ];
        let ids: Vec<String> = slowest(&cases, 3)
            .iter()
            .map(|t| t.id.local().to_owned())
            .collect();
        assert_eq!(ids, ["b", "c", "d"]);
        assert_eq!(cases[0].micros, 1000);
    }

    #[test]
    fn deserialize_opt_millis_reads_valid_values_and_rejects_invalid_ones() {
        let id = CaseId::new(SuiteId::new("s"), "case");

        let int: Sample = serde_json::from_str(r#"{"duration": 42}"#).unwrap();
        assert_eq!(
            CaseTiming::new(id.clone(), int.duration.unwrap()).micros,
            42_000
        );

        let frac: Sample = serde_json::from_str(r#"{"duration": 12.5}"#).unwrap();
        assert_eq!(
            CaseTiming::new(id.clone(), frac.duration.unwrap()).micros,
            12_500
        );

        let zero: Sample = serde_json::from_str(r#"{"duration": 0}"#).unwrap();
        assert_eq!(CaseTiming::new(id, zero.duration.unwrap()).micros, 0);

        let null: Sample = serde_json::from_str(r#"{"duration": null}"#).unwrap();
        assert_eq!(null.duration, None);

        let omitted: Sample = serde_json::from_str("{}").unwrap();
        assert_eq!(omitted.duration, None);

        assert!(serde_json::from_str::<Sample>(r#"{"duration": -1.0}"#).is_err());
        assert!(serde_json::from_str::<Sample>(r#"{"duration": 1e30}"#).is_err());
    }
}
