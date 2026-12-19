//! Reading what cargo-mutants decided: `mutants.out/outcomes.json`, one
//! [`Mutant`] per tested mutant with its [`Verdict`]. The unmutated baseline
//! must have passed: a failing baseline means the tests were red before any
//! mutation, so no verdict would mean anything.

use anyhow::Context as _;
use serde::Deserialize;

/// What the tests did with one mutant.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Verdict {
    /// A test failed: the behaviour is pinned.
    Caught,
    /// Every test passed: no test pins this behaviour.
    Survived,
    /// The tests ran past the time bound (often an infinite loop the mutant
    /// made): not a survivor, but reported.
    Timeout,
    /// The mutant does not compile: says nothing about the tests.
    Unviable,
}

/// One tested mutant.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub(crate) struct Mutant {
    /// Relative to the workspace root.
    pub(crate) file: String,
    pub(crate) line: u32,
    /// The enclosing function (`Type::method`), or `None` for a mutant
    /// outside any function.
    pub(crate) function: Option<String>,
    /// cargo-mutants' one-line description (`file:line:col: replace … with …`).
    pub(crate) description: String,
    pub(crate) verdict: Verdict,
}

#[derive(Deserialize)]
struct Outcomes {
    outcomes: Vec<Outcome>,
}

#[derive(Deserialize)]
struct Outcome {
    scenario: Scenario,
    summary: String,
    log_path: String,
}

#[derive(Deserialize)]
enum Scenario {
    Baseline,
    Mutant(Box<Raw>),
}

#[derive(Deserialize)]
struct Raw {
    name: String,
    file: String,
    function: Option<Function>,
    span: Span,
}

#[derive(Deserialize)]
struct Function {
    function_name: String,
}

#[derive(Deserialize)]
struct Span {
    start: Position,
}

#[derive(Deserialize)]
struct Position {
    line: u32,
}

/// The tested mutants in `json` (the text of `outcomes.json`), in file order.
/// An error when the unmutated baseline did not pass, or a summary is one
/// this version does not know.
pub(crate) fn parse(json: &str) -> anyhow::Result<Vec<Mutant>> {
    let outcomes: Outcomes = serde_json::from_str(json).context("parsing outcomes.json")?;
    let mut mutants = Vec::new();
    for outcome in outcomes.outcomes {
        let raw = match outcome.scenario {
            Scenario::Baseline if outcome.summary == "Success" => continue,
            Scenario::Baseline => anyhow::bail!(
                "the tests fail without any mutation ({}; log: mutants.out/{}): fix them first, \
                 then rerun `cargo xtask mutants`",
                outcome.summary,
                outcome.log_path
            ),
            Scenario::Mutant(raw) => raw,
        };
        let verdict = match outcome.summary.as_str() {
            "CaughtMutant" => Verdict::Caught,
            "MissedMutant" => Verdict::Survived,
            "Timeout" => Verdict::Timeout,
            "Unviable" => Verdict::Unviable,
            other => anyhow::bail!(
                "{}: unknown cargo-mutants summary `{other}` (log: mutants.out/{}); \
                 the pinned version in .config/tools.toml may have changed its format",
                raw.name,
                outcome.log_path
            ),
        };
        mutants.push(Mutant {
            file: raw.file,
            line: raw.span.start.line,
            function: raw.function.map(|f| f.function_name),
            description: raw.name,
            verdict,
        });
    }
    mutants.sort_by(|a, b| (&a.file, a.line).cmp(&(&b.file, b.line)));
    Ok(mutants)
}

#[cfg(test)]
mod tests {
    use super::{Verdict, parse};

    fn mutant(summary: &str, line: u32, function: &str) -> String {
        format!(
            r#"{{"scenario":{{"Mutant":{{"name":"a.rs:{line}:9: replace f with g","package":"p","file":"a.rs","function":{{"function_name":"{function}","return_type":"","span":{{"start":{{"line":1,"column":1}},"end":{{"line":9,"column":1}}}}}},"span":{{"start":{{"line":{line},"column":9}},"end":{{"line":{line},"column":10}}}},"replacement":"g","genre":"FnValue"}}}},"summary":"{summary}","log_path":"log/a.log","diff_path":null}}"#
        )
    }

    fn outcomes(baseline: &str, mutants: &[String]) -> String {
        let base = format!(
            r#"{{"scenario":"Baseline","summary":"{baseline}","log_path":"log/baseline.log","diff_path":null,"phase_results":[]}}"#
        );
        let all: Vec<String> = std::iter::once(base)
            .chain(mutants.iter().cloned())
            .collect();
        format!(r#"{{"outcomes":[{}],"total_mutants":0}}"#, all.join(","))
    }

    #[test]
    fn every_summary_becomes_a_verdict_in_line_order() {
        let json = outcomes(
            "Success",
            &[
                mutant("MissedMutant", 7, "Plan::run"),
                mutant("CaughtMutant", 3, "f"),
                mutant("Timeout", 9, "g"),
                mutant("Unviable", 8, "h"),
            ],
        );
        let mutants = parse(&json).unwrap();
        let seen: Vec<(u32, Verdict)> = mutants.iter().map(|m| (m.line, m.verdict)).collect();
        assert_eq!(
            seen,
            [
                (3, Verdict::Caught),
                (7, Verdict::Survived),
                (8, Verdict::Unviable),
                (9, Verdict::Timeout),
            ]
        );
        assert_eq!(mutants[1].function.as_deref(), Some("Plan::run"));
        assert_eq!(mutants[1].description, "a.rs:7:9: replace f with g");
    }

    #[test]
    fn a_failing_baseline_or_an_unknown_summary_is_an_error() {
        let error = parse(&outcomes("Failure", &[])).unwrap_err();
        assert!(
            error.to_string().contains("fail without any mutation"),
            "{error}"
        );
        let error = parse(&outcomes("Success", &[mutant("Exploded", 1, "f")])).unwrap_err();
        assert!(
            error.to_string().contains("unknown cargo-mutants summary"),
            "{error}"
        );
    }
}
