//! A probe and its steps: the table's row type, the dataset it runs on and
//! the phase of each step.

use serde::Serialize;

use super::{Cli, Http};

/// One row of the probe table.
#[derive(Debug)]
pub(crate) struct Probe {
    /// The fixture's file stem: `conformance/fixtures/oracle/<name>.json`.
    pub(crate) name: &'static str,
    /// The open questions (`OQ-n`) or suite case groups the probe settles.
    pub(crate) settles: &'static str,
    /// Whether the recorder gives the probe a fresh scratch dataset (`<dataset>`).
    pub(crate) scratch: Scratch,
    pub(crate) steps: Vec<Step>,
}

/// The dataset a probe runs on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Scratch {
    /// A new, empty, private dataset the recorder creates before the first
    /// step and deletes after the last, whatever happened in between.
    Dataset,
    /// No dataset of the recorder's: the steps name only datasets they make
    /// themselves (and their `Teardown` steps delete).
    None,
}

/// What a step is for: the probe itself, the state it needs, or cleaning up
/// what the steps made outside the scratch dataset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Phase {
    Setup,
    Probe,
    Teardown,
}

/// One step, in placeholder form: a request to the hosted API or a run of
/// the pinned Sanity CLI. Built by [`Http::note`] or [`Cli::note`], so every
/// step says what it varies.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Step {
    pub(crate) phase: Phase,
    /// The axis this step varies (missing or existing, API version, …).
    pub(crate) note: String,
    /// When this step fails, the later steps that need `gate` are not run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) gates: Option<Gate>,
    /// Run only when the step that gates `gate` succeeded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) needs: Option<Gate>,
    #[serde(flatten)]
    pub(crate) action: Action,
}

/// A step whose output later steps need: when it fails (a CLI run that
/// exits non-zero, an answer that is not 2xx), they are recorded as not
/// run instead of running against what it did not make.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, strum::IntoStaticStr)]
#[serde(rename_all = "camelCase")]
#[strum(serialize_all = "lowercase")]
pub(crate) enum Gate {
    /// The first export: the import reads its archive.
    Export,
    /// The private dataset must exist before import or cleanup.
    #[strum(serialize = "target creation")]
    Target,
    /// The hosted import: the export of its target dataset needs it.
    Import,
    /// A disabled webhook created by the probe: edits and cleanup need it.
    #[strum(serialize = "hook creation")]
    Hook,
}

impl Gate {
    /// The gated step, as `record` names it.
    pub(crate) fn name(self) -> &'static str {
        self.into()
    }
}

/// What a step does. Untagged and flattened: an HTTP step's fixture form is
/// its request's fields, a CLI step's its `sanity` arguments.
#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
pub(crate) enum Action {
    Http(Http),
    Cli(Cli),
}

impl Step {
    pub(super) fn new(note: String, action: Action) -> Self {
        Self {
            phase: Phase::Probe,
            note,
            gates: None,
            needs: None,
            action,
        }
    }

    /// The step with another note (a shared setup step that varies here).
    pub(crate) fn note(mut self, note: impl Into<String>) -> Self {
        self.note = note.into();
        self
    }

    pub(crate) fn setup(mut self) -> Self {
        self.phase = Phase::Setup;
        self
    }

    /// When this step fails, the steps that need `gate` are not run.
    pub(crate) fn gates(mut self, gate: Gate) -> Self {
        self.gates = Some(gate);
        self
    }

    /// This step runs only when the step that gates `gate` succeeded.
    pub(crate) fn needs(mut self, gate: Gate) -> Self {
        self.needs = Some(gate);
        self
    }

    pub(crate) fn teardown(mut self) -> Self {
        self.phase = Phase::Teardown;
        self
    }

    /// The CLI run of this step, if it is one.
    pub(crate) fn cli(&self) -> Option<&Cli> {
        match &self.action {
            Action::Cli(cli) => Some(cli),
            Action::Http(_) => None,
        }
    }
}
