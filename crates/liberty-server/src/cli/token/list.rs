//! `liberty token list --project <p> [--format text|json]`: the tokens of
//! one project (`token.list`, every page), oldest first. Never a token's
//! text or digest: the command hands out neither ([`Robot`]).
//!
//! - `text` (default): one line per token, tab-separated: id, label, roles
//!   (comma-separated; one for a token made here),
//!   created at, last used at (`never` when unused). Times are RFC 3339 in
//!   UTC; a label's control characters (only those: tab, newline, …) are
//!   escaped as `\t`, `\n`, `\u{..}`, so a line is always one token. No
//!   header line.
//! - `json`: one array of `{id, label, role, createdAt, lastUsedAt}`
//!   (`lastUsedAt` is `null` when unused); a project without tokens is
//!   `[]`.
//! - A project that does not exist fails (exit 1, nothing on stdout),
//!   never an empty list.
//!
//! `last_used_at` is written at most once per `AuthLimits::last_used_flush`
//! by the running server, so it can lag a use by that long.

use std::io::Write;
use std::num::NonZeroU8;

use anyhow::Context as _;
use clap::{Args, ValueEnum};
use liberty_core::ProjectId;
use liberty_manage::tokens::{List, Robot};
use serde_json::json;

use crate::cli::operator;
use crate::database::DatabaseConfig;

/// How `liberty token list` prints the tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum ListFormat {
    /// One tab-separated line per token, for people and `cut`.
    Text,
    /// One JSON array, for scripts.
    Json,
}

/// Flags of `liberty token list`.
#[derive(Debug, Clone, Args)]
pub(crate) struct ListConfig {
    /// The project whose tokens to list.
    #[arg(long)]
    pub(crate) project: ProjectId,
    /// `text` (one tab-separated line per token) or `json` (one array).
    #[arg(long, value_enum, default_value_t = ListFormat::Text)]
    pub(crate) format: ListFormat,
    /// The database.
    #[command(flatten)]
    pub(crate) database: DatabaseConfig,
}

/// Runs `liberty token list`.
pub(super) async fn run(config: ListConfig) -> anyhow::Result<()> {
    let mut tokens = all_tokens(&config).await.with_context(|| {
        format!(
            "cannot list the tokens of project {} (does the project exist? \
             `liberty seed --project {}` creates it)",
            config.project, config.project
        )
    })?;
    // RFC 3339 UTC text with fixed-width microseconds sorts as time.
    tokens.sort_by(|a, b| (&a.created_at, &a.id).cmp(&(&b.created_at, &b.id)));
    let mut out = std::io::stdout().lock();
    match config.format {
        ListFormat::Text => write_text(&mut out, &tokens),
        ListFormat::Json => write_json(&mut out, &tokens),
    }
    .context("printing the tokens")
}

/// The page size asked of `token.list`: its largest.
const PAGE: NonZeroU8 = NonZeroU8::MAX;

/// Every page of `token.list`, each in its own call: a page shorter than
/// the largest is the last.
async fn all_tokens(config: &ListConfig) -> anyhow::Result<Vec<Robot>> {
    let store = operator::connect(&config.database).await?;
    let mut tokens = Vec::new();
    let mut after = None;
    loop {
        let page = operator::apply(
            &store,
            List {
                project: config.project.clone(),
                after,
                limit: Some(PAGE),
            },
            None,
        )
        .await?;
        let full = page.len() == usize::from(PAGE.get());
        after = page.last().map(|robot| robot.id.clone());
        tokens.extend(page);
        if !full {
            return Ok(tokens);
        }
    }
}

/// One JSON array and a newline.
fn write_json(out: &mut impl Write, tokens: &[Robot]) -> std::io::Result<()> {
    serde_json::to_writer(&mut *out, &json(tokens))?;
    writeln!(out)
}

/// One tab-separated line per token.
fn write_text(out: &mut impl Write, tokens: &[Robot]) -> std::io::Result<()> {
    for token in tokens {
        let last_used = token.last_used_at.as_deref().unwrap_or("never");
        writeln!(
            out,
            "{}\t{}\t{}\t{}\t{last_used}",
            token.id,
            escape_controls(&token.label),
            token.roles.join(","),
            token.created_at,
        )?;
    }
    Ok(())
}

/// `label` with each control character escaped (`\t`, `\n`, `\u{1b}`),
/// so it never splits a line or a column; everything else as typed.
fn escape_controls(label: &str) -> String {
    let mut escaped = String::with_capacity(label.len());
    for c in label.chars() {
        if c.is_control() {
            escaped.extend(c.escape_default());
        } else {
            escaped.push(c);
        }
    }
    escaped
}

/// One JSON array of the tokens.
fn json(tokens: &[Robot]) -> serde_json::Value {
    tokens
        .iter()
        .map(|token| {
            json!({
                "id": token.id.to_string(),
                "label": token.label,
                "role": token.roles.join(","),
                "createdAt": token.created_at,
                "lastUsedAt": token.last_used_at,
            })
        })
        .collect()
}
