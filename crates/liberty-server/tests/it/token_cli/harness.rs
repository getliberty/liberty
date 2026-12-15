//! Token-specific commands shared with the MCP tests.

use std::process::Output;

use crate::cli::harness::run_checked;
pub(crate) use crate::cli::harness::{prepare, url_of};

/// Run a token or account command and require success.
#[track_caller]
pub(crate) fn liberty(url: &str, args: &[&str]) -> Output {
    run_checked(url, args, None)
}

/// Creates a token in `project` and returns its text.
pub(crate) fn create(url: &str, project: &str, role: &str, label: &str) -> String {
    let output = liberty(
        url,
        &[
            "token",
            "create",
            "--project",
            project,
            "--role",
            role,
            "--label",
            label,
        ],
    );
    let stdout = std::str::from_utf8(&output.stdout).expect("utf-8");
    stdout.strip_suffix('\n').expect("one line").to_owned()
}

/// `liberty token list --project <project> --format json`, parsed.
pub(crate) fn list_json(url: &str, project: &str) -> Vec<serde_json::Value> {
    let output = liberty(
        url,
        &["token", "list", "--project", project, "--format", "json"],
    );
    let parsed: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("`--format json` prints JSON");
    parsed.as_array().expect("a JSON array").clone()
}
