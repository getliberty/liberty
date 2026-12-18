//! `#[instrument]` attributes: what each one records. Matched as
//! `#[instrument]`, `#[tracing::instrument]`, `#[::tracing::instrument]`,
//! and as an attribute of `#[cfg_attr(…, …)]`; an import under another
//! name (`use tracing::instrument as traced`) is not matched.

use super::fields::{Field, fields_of, split};
use crate::tidy::model::{Delim, RustFile, TokKind};

/// What an `#[instrument]` attribute of product code records that the
/// telemetry catalog does not govern.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Instrumented {
    /// No `skip_all`: every argument becomes a span field.
    NoSkipAll(u32),
    /// `ret` or `err`: the return value's `Debug`/`Display`, or the
    /// error's, recorded as a span event field.
    Records(u32, &'static str),
    /// A field named in `fields(…)`: judged like any span field.
    Field(Field),
}

/// Every `#[instrument]` of `file` outside test code, by what it records.
pub(super) fn instruments(file: &RustFile) -> Vec<Instrumented> {
    let mut found = Vec::new();
    for (at, tok) in file.tokens.toks.iter().enumerate() {
        let opens_attribute = file.punct_at(at) == Some('#')
            && matches!(
                file.tokens.get(at + 1).map(|t| t.kind),
                Some(TokKind::Open(Delim::Bracket))
            );
        if !opens_attribute || file.is_test_line(tok.line) {
            continue;
        }
        for name in instrument_names(file, at + 2) {
            found.extend(judge(file, name));
        }
    }
    found
}

/// The `instrument` tokens of the attribute body starting at `start`: its
/// path, or each attribute of a `cfg_attr(condition, …)`.
fn instrument_names(file: &RustFile, start: usize) -> Vec<usize> {
    let cfg_attr = file.ident_at(start) == Some("cfg_attr")
        && matches!(
            file.tokens.get(start + 1).map(|t| t.kind),
            Some(TokKind::Open(Delim::Paren))
        );
    if !cfg_attr {
        return instrument_path(file, start).into_iter().collect();
    }
    let close = file.tokens.skip_group(start + 1) - 1;
    split(file, start + 2, close)
        .into_iter()
        .skip(1) // The condition.
        .filter_map(|(from, _)| instrument_path(file, from))
        .collect()
}

/// The `instrument` token of the path at `at` (`instrument`,
/// `tracing::instrument` or `::tracing::instrument`), if it is one.
fn instrument_path(file: &RustFile, mut at: usize) -> Option<usize> {
    let path_sep = |at: usize| file.punct_at(at) == Some(':') && file.punct_at(at + 1) == Some(':');
    if path_sep(at) {
        at += 2;
    }
    if file.ident_at(at) == Some("tracing") && path_sep(at + 1) {
        at += 3;
    }
    (file.ident_at(at) == Some("instrument")).then_some(at)
}

/// What the `instrument` at `at` records, judged by its arguments.
fn judge(file: &RustFile, at: usize) -> Vec<Instrumented> {
    let line = file.tokens.toks[at].line;
    let has_arguments = matches!(
        file.tokens.get(at + 1).map(|t| t.kind),
        Some(TokKind::Open(Delim::Paren))
    );
    if !has_arguments {
        return vec![Instrumented::NoSkipAll(line)];
    }
    let close = file.tokens.skip_group(at + 1) - 1;
    let mut found = Vec::new();
    let mut skips = false;
    for (from, to) in split(file, at + 2, close) {
        match file.ident_at(from) {
            Some("skip_all") => skips = true,
            Some("ret") => found.push(Instrumented::Records(file.tokens.toks[from].line, "ret")),
            Some("err") => found.push(Instrumented::Records(file.tokens.toks[from].line, "err")),
            Some("fields") if to > from + 1 => {
                let inner_close = file.tokens.skip_group(from + 1) - 1;
                found.extend(
                    split(file, from + 2, inner_close)
                        .into_iter()
                        .flat_map(|(start, stop)| fields_of(file, start, stop))
                        .map(Instrumented::Field),
                );
            }
            _ => {}
        }
    }
    if !skips {
        found.insert(0, Instrumented::NoSkipAll(line));
    }
    found
}
