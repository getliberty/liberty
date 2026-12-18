//! The fields a `tracing` macro call names, read from the file's tokens.

use crate::tidy::model::{Delim, LitKind, RustFile, TokKind};

/// What a macro call makes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Site {
    /// An event (`info!`): fields, then the format string and its args.
    Event,
    /// An event with an explicit level first (`event!(Level::INFO, …)`).
    LeveledEvent,
    /// A span (`info_span!`): its name, then fields.
    Span,
    /// A span with an explicit level first (`span!(Level::INFO, …)`).
    LeveledSpan,
}

impl Site {
    fn of(name: &str) -> Option<Self> {
        match name {
            "trace" | "debug" | "info" | "warn" | "error" => Some(Self::Event),
            "event" => Some(Self::LeveledEvent),
            "trace_span" | "debug_span" | "info_span" | "warn_span" | "error_span" => {
                Some(Self::Span)
            }
            "span" => Some(Self::LeveledSpan),
            _ => None,
        }
    }

    pub(super) fn is_span(self) -> bool {
        matches!(self, Self::Span | Self::LeveledSpan)
    }

    /// The positional arguments before the fields: the level, the name.
    fn leading(self) -> usize {
        match self {
            Self::Event => 0,
            Self::LeveledEvent | Self::Span => 1,
            Self::LeveledSpan => 2,
        }
    }
}

/// One field a call names: its line and name.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Field {
    pub(super) line: u32,
    pub(super) name: String,
    /// One bare identifier (`error`), not an attribute-key form: on an
    /// event, a local stdout field that the log export never sends.
    pub(super) bare: bool,
}

/// Every field named by a tracing macro call of `file` outside test code
/// that telemetry may export: every span field, and every event field in
/// attribute-key form. An event's bare names are left out: the log export
/// keeps listed keys only, and no key is a bare name.
pub(super) fn calls(file: &RustFile) -> Vec<(Site, Field)> {
    let mut fields = Vec::new();
    for (at, tok) in file.tokens.toks.iter().enumerate() {
        let Some((name, site)) = file
            .ident_at(at)
            .and_then(|name| Some((name, Site::of(name)?)))
        else {
            continue;
        };
        if !file.is_macro_call(at, name)
            || file.is_test_line(tok.line)
            || !is_tracing_path(file, at)
        {
            continue;
        }
        let end = file.tokens.skip_group(at + 2) - 1;
        let arguments = split(file, at + 3, end);
        let positional = arguments
            .iter()
            .filter(|&&(start, _)| !is_keyword_argument(file, start));
        let mut leading = site.leading();
        for &(start, stop) in positional {
            if leading > 0 {
                leading -= 1;
                continue;
            }
            if !site.is_span() && is_string(file, start, stop) {
                break; // The format string: the rest are its arguments.
            }
            let judged = fields_of(file, start, stop)
                .into_iter()
                .filter(|field| site.is_span() || !field.bare);
            fields.extend(judged.map(|field| (site, field)));
        }
    }
    fields
}

/// Whether the macro at `at` is `tracing`'s: called bare or as `tracing::…`.
fn is_tracing_path(file: &RustFile, at: usize) -> bool {
    let path = at >= 2 && file.punct_at(at - 1) == Some(':') && file.punct_at(at - 2) == Some(':');
    !path || (at >= 3 && file.ident_at(at - 3) == Some("tracing"))
}

/// The top-level comma-separated arguments in tokens `start..end`, as
/// token ranges (empty ones dropped).
pub(super) fn split(file: &RustFile, start: usize, end: usize) -> Vec<(usize, usize)> {
    let mut arguments = Vec::new();
    let mut from = start;
    let mut at = start;
    while at < end {
        match file.tokens.toks[at].kind {
            TokKind::Open(_) => {
                at = file.tokens.skip_group(at);
                continue;
            }
            TokKind::Punct { ch: ',', .. } => {
                arguments.push((from, at));
                from = at + 1;
            }
            _ => {}
        }
        at += 1;
    }
    arguments.push((from, end));
    arguments.retain(|(from, to)| from < to);
    arguments
}

/// `target: …`, `parent: …` or `name: …` (one `:`, not a path).
fn is_keyword_argument(file: &RustFile, start: usize) -> bool {
    matches!(file.ident_at(start), Some("target" | "parent" | "name"))
        && file.punct_at(start + 1) == Some(':')
        && file.punct_at(start + 2) != Some(':')
}

/// Whether tokens `start..stop` are one string literal.
fn is_string(file: &RustFile, start: usize, stop: usize) -> bool {
    stop == start + 1 && literal_text(file, start).is_some()
}

/// The value of the string literal at `at`.
fn literal_text(file: &RustFile, at: usize) -> Option<String> {
    let literal = file.tokens.literal(file.tokens.get(at)?)?;
    (literal.kind == LitKind::Str).then(|| literal.value.clone())
}

/// The fields of one argument, tokens `start..stop`: one field, or each
/// field of a `{ … }` group; nothing when it is no field (a name, a level).
pub(super) fn fields_of(file: &RustFile, start: usize, stop: usize) -> Vec<Field> {
    if let TokKind::Open(Delim::Brace) = file.tokens.toks[start].kind
        && file.tokens.skip_group(start) == stop
    {
        return split(file, start + 1, stop - 1)
            .into_iter()
            .flat_map(|(from, to)| fields_of(file, from, to))
            .collect();
    }
    let at = start + usize::from(matches!(file.punct_at(start), Some('%' | '?')));
    let line = file.tokens.toks[start].line;
    if let Some(name) = literal_text(file, at) {
        let bare = false;
        return vec![Field { line, name, bare }];
    }
    let mut name = String::new();
    let mut next = at;
    while let Some(part) = file.ident_at(next) {
        name.push_str(part.trim_start_matches("r#"));
        if file.punct_at(next + 1) != Some('.') || next + 2 >= stop {
            next += 1;
            break;
        }
        name.push('.');
        next += 2;
    }
    let ends_field = next == stop || file.punct_at(next) == Some('=');
    if name.is_empty() || !ends_field {
        return Vec::new();
    }
    let bare = !name.contains('.');
    vec![Field { line, name, bare }]
}
