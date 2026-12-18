//! Values a step reads from its JSON stdout for the scenario's later steps
//! (`[[scenario.step.capture]]`, used as `{{name}}` in their `args` and
//! `auth-token`): what the CLI printed (an id, a token it just created)
//! is what the next command must name. [`validate`] checks every
//! `{{name}}` is a fixed variable or captured by an earlier step;
//! [`Captured`] holds a run's values.

use std::collections::BTreeMap;

use anyhow::ensure;
use serde::Deserialize;
use serde_json::Value;

use super::scenario::{DOCUMENTS, Scenario, Step};

/// The variables [`super::scenario::TemplateVars`] expands.
const FIXED: [&str; 4] = ["project", "dataset", "workspace", "artifacts"];

/// One value a step captures.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Capture {
    /// The variable, used as `{{name}}`.
    pub(super) name: String,
    /// Where it sits in the step's stdout (a JSON pointer, RFC 6901).
    pub(super) pointer: String,
}

/// A scenario's captured values so far.
#[derive(Debug, Default)]
pub(super) struct Captured(BTreeMap<String, String>);

impl Captured {
    /// `text` with each captured `{{name}}` replaced by its value.
    pub(super) fn expand(&self, text: &str) -> String {
        self.0.iter().fold(text.to_owned(), |text, (name, value)| {
            text.replace(&format!("{{{{{name}}}}}"), value)
        })
    }

    /// Records `step`'s captures from its `stdout`; `Err` says which value
    /// the output lacks (the step fails).
    pub(super) fn record(&mut self, step: &Step, stdout: &str) -> Result<(), String> {
        if step.capture.is_empty() {
            return Ok(());
        }
        let json: Value = serde_json::from_str(stdout)
            .map_err(|error| format!("stdout is not JSON ({error}); nothing to capture"))?;
        for capture in &step.capture {
            let value = match json.pointer(&capture.pointer) {
                Some(Value::String(text)) => text.clone(),
                Some(Value::Number(number)) => number.to_string(),
                other => {
                    return Err(format!(
                        "capture `{}`: {} is {other:?}, not a string or number",
                        capture.name, capture.pointer
                    ));
                }
            };
            self.0.insert(capture.name.clone(), value);
        }
        Ok(())
    }
}

/// Every `{{name}}` in `scenario` is fixed, [`DOCUMENTS`] or captured by an
/// earlier step; capture names are unique and not fixed.
pub(super) fn validate(scenario: &Scenario) -> anyhow::Result<()> {
    let mut known: Vec<&str> = FIXED.to_vec();
    for step in &scenario.step {
        let texts = step.args.iter().chain(&step.auth_token);
        for text in texts.filter(|text| *text != DOCUMENTS) {
            for name in placeholders(text) {
                ensure!(
                    known.contains(&name),
                    "step `{}::{}` uses `{{{{{name}}}}}`, which no earlier step captures",
                    scenario.id,
                    step.id
                );
            }
        }
        for capture in &step.capture {
            let name = capture.name.as_str();
            ensure!(
                !name.is_empty() && !known.contains(&name),
                "step `{}::{}` captures `{name}`, a name already in use",
                scenario.id,
                step.id
            );
            ensure!(
                capture.pointer.starts_with('/'),
                "step `{}::{}` captures `{name}` at `{}`: a JSON pointer starts with `/`",
                scenario.id,
                step.id,
                capture.pointer
            );
            known.push(name);
        }
    }
    Ok(())
}

/// The names between `{{` and `}}` in `text`, in order. O(length).
fn placeholders(text: &str) -> impl Iterator<Item = &str> {
    text.split("{{")
        .skip(1)
        .filter_map(|rest| rest.split_once("}}").map(|(name, _)| name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::suites::cli_smoke::scenario::ScenarioFile;

    const SCENARIO: &str = r#"
        [[scenario]]
        id = "tokens"
        description = "capture and reuse"
        [[scenario.step]]
        id = "add"
        args = ["tokens", "add", "x", "--json"]
        exit = "zero"
        capture = [{name = "robot-id", pointer = "/id"}, {name = "robot-token", pointer = "/token"}]
        [[scenario.step]]
        id = "use"
        args = ["documents", "query", "*", "--project-id", "{{project}}"]
        auth-token = "{{robot-token}}"
        exit = "zero"
        [[scenario.step]]
        id = "delete"
        args = ["tokens", "delete", "{{robot-id}}", "--yes"]
        exit = "zero"
    "#;

    #[test]
    fn captures_feed_later_steps_and_unknown_names_are_refused() {
        let file = ScenarioFile::parse(SCENARIO).expect("valid captures");
        let steps = &file.scenario[0].step;
        let mut captured = Captured::default();
        captured
            .record(&steps[0], r#"{"id": "r1", "token": "sk", "n": 1}"#)
            .unwrap();
        assert_eq!(captured.expand("{{robot-id}}:{{robot-token}}"), "r1:sk");
        assert_eq!(
            captured.expand("{{project}}"),
            "{{project}}",
            "fixed ones stay"
        );
        let missing = captured.record(&steps[0], r#"{"id": "r1"}"#);
        assert!(missing.unwrap_err().contains("robot-token"));
        assert!(captured.record(&steps[0], "API token created").is_err());

        for (from, to) in [
            ("{{robot-token}}", "{{never}}"),
            ("{name = \"robot-id\"", "{name = \"project\""),
            ("pointer = \"/id\"", "pointer = \"id\""),
        ] {
            let broken = SCENARIO.replacen(from, to, 1);
            assert!(ScenarioFile::parse(&broken).is_err(), "{to}");
        }
        let early = SCENARIO.replacen(
            "[\"tokens\", \"add\", \"x\", \"--json\"]",
            "[\"{{robot-id}}\"]",
            1,
        );
        assert!(
            ScenarioFile::parse(&early).is_err(),
            "used before it is captured"
        );
    }
}
