//! `doc-commands`: every `cargo xtask …` a doc names in a code span or a
//! code block runs: its subcommands and its flags exist in [`Cli`] (clap).
//! The command list lives in `cargo xtask --help`; a renamed or removed
//! command fails here instead of drifting in the docs
//! (agentic/doc-command-drift). Dated history (research notes, plans,
//! decision entries) quotes commands as they were and is not checked.

use clap::{Command, CommandFactory as _};

use crate::cli::Cli;
use crate::tidy::model::{Model, Tracked};
use crate::tidy::rules::TidyRule;
use crate::tidy::{Finding, Rule};

/// Docs that record history, not instructions, and upstream sources.
const HISTORY: &[&str] = &[
    "docs/research/",
    "docs/superpowers/",
    "docs/spikes/",
    "docs/decisions",
    "vendor/",
];

/// Where an xtask invocation starts inside a code span or block line.
const INVOCATIONS: &[&str] = &["cargo xtask ", "debug/xtask "];

/// `doc-commands`.
pub(crate) struct DocCommands;

impl TidyRule for DocCommands {
    fn id(&self) -> &'static str {
        "doc-commands"
    }

    fn description(&self) -> &'static str {
        "every `cargo xtask …` a doc names exists: its subcommands and flags are in the clap CLI"
    }

    fn check(&self, model: &Model) -> anyhow::Result<Vec<Finding>> {
        let mut cli = Cli::command();
        cli.build();
        let mut findings = Vec::new();
        for tracked in model.tracked()? {
            let Tracked::Text(file) = tracked else {
                continue;
            };
            let path = file.path.as_str();
            if file.path.extension() != Some("md") || HISTORY.iter().any(|h| path.starts_with(h)) {
                continue;
            }
            for (line, message) in check_text(&cli, &file.text) {
                findings.push(Finding::error(&file.path, Rule::DocCommand, message).at_line(line));
            }
        }
        Ok(findings)
    }
}

/// The problems of every invocation in `text`: (line, message).
pub(super) fn check_text(cli: &Command, text: &str) -> Vec<(u32, String)> {
    let mut problems = Vec::new();
    let mut fenced = false;
    for (number, line) in (1u32..).zip(text.lines()) {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
            continue;
        }
        let code: Vec<&str> = if fenced {
            vec![line]
        } else {
            line.split('`').skip(1).step_by(2).collect()
        };
        for span in code {
            for invocation in invocations(span) {
                if let Some(problem) = check_invocation(cli, invocation) {
                    problems.push((number, problem));
                }
            }
        }
    }
    problems
}

/// The words after each xtask invocation in `span`.
fn invocations(span: &str) -> Vec<&str> {
    let mut found = Vec::new();
    for prefix in INVOCATIONS {
        found.extend(
            span.match_indices(prefix)
                .map(|(at, _)| &span[at + prefix.len()..]),
        );
    }
    if let Some(rest) = span.strip_prefix("xtask ") {
        found.push(rest);
    }
    found
}

/// Whether `word` ends the command (a shell operator, prose, a pipe).
fn ends_command(word: &str) -> bool {
    matches!(word, "|" | "||" | "&&" | ";" | ">" | "2>&1" | "or" | "and")
        || word.starts_with(['(', ')', '#', '>'])
}

/// Whether `word` stands for a value the reader fills in.
fn is_placeholder(word: &str) -> bool {
    word.starts_with(['<', '[', '{', '$', '"', '\'']) || word.contains('…') || word == "..."
}

/// Punctuation of the prose or markup around a command, not part of it.
const TRAILING: &[char] = &[')', '"', '\'', ',', '.', ':', ';', '`'];

/// What is wrong with `cargo xtask <words>`, if anything.
fn check_invocation(cli: &Command, words: &str) -> Option<String> {
    let mut command = cli;
    let mut path = String::from("cargo xtask");
    let mut words = words.split_whitespace();
    let mut positional_seen = false;
    // Flags given to `command`; `elided` once the doc leaves words out
    // (`…`, `<…>`, alternatives) or asks for help.
    let mut given: Vec<&clap::Arg> = Vec::new();
    let mut elided = false;
    while let Some(word) = words.next() {
        if ends_command(word) {
            break;
        }
        let word = word.trim_end_matches(TRAILING);
        elided |= is_placeholder(word) || word.contains('|');
        if let Some(flag) = word.strip_prefix('-') {
            let (name, inline_value) = match flag.split_once('=') {
                Some((name, _)) => (name, true),
                None => (flag, false),
            };
            let Some(arg) = find_flag(command, name) else {
                return Some(format!(
                    "`{path}` has no flag `{word}`; see `{path} --help` and fix the doc"
                ));
            };
            elided |= matches!(arg.get_long(), Some("help" | "version"));
            if arg.get_action().takes_values() && !inline_value {
                elided |= words.next().is_some_and(is_placeholder);
            }
            given.push(arg);
            continue;
        }
        if word.is_empty() || is_placeholder(word) || positional_seen || !command.has_subcommands()
        {
            positional_seen = true;
            continue;
        }
        // `new crate|module|decision`: each alternative must exist.
        if let Some(problem) = missing_subcommand(command, &path, word) {
            return Some(problem);
        }
        let mut alternatives = word.split('|');
        match (alternatives.next(), alternatives.next()) {
            (Some(name), None) => {
                path = format!("{path} {name}");
                command = command.find_subcommand(name)?;
                given.clear();
            }
            _ => positional_seen = true,
        }
    }
    if elided || command.has_subcommands() {
        return None;
    }
    missing_required_flag(command, &given, &path)
}

/// The problem with `word` as a subcommand of `command` (at `path`): an
/// alternative of `a|b` that does not exist.
fn missing_subcommand(command: &Command, path: &str, word: &str) -> Option<String> {
    let missing = word
        .split('|')
        .find(|name| command.find_subcommand(name).is_none())?;
    Some(format!(
        "`{path}` has no subcommand `{missing}`; see `{path} --help` and fix the doc \
         (a planned command is named without `cargo xtask`: \"the planned `{missing}` subcommand\")"
    ))
}

/// The problem with a full invocation of `command` (at `path`) given the
/// flags `given`: a required long flag it leaves out.
fn missing_required_flag(command: &Command, given: &[&clap::Arg], path: &str) -> Option<String> {
    let missing = command.get_arguments().find(|arg| {
        arg.is_required_set()
            && arg.get_long().is_some()
            && !given.iter().any(|g| g.get_id() == arg.get_id())
    })?;
    Some(format!(
        "`{path}` needs `--{}`; add it to the doc (see `{path} --help`)",
        missing.get_long()?
    ))
}

/// The flag `name` (`-x` or `--long`, without its first `-`) of `command`.
fn find_flag<'a>(command: &'a Command, name: &str) -> Option<&'a clap::Arg> {
    if let Some(long) = name.strip_prefix('-') {
        return command.get_arguments().find(|a| a.get_long() == Some(long));
    }
    let mut chars = name.chars();
    match (chars.next(), chars.next()) {
        (Some(short), None) => command
            .get_arguments()
            .find(|a| a.get_short() == Some(short)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory as _;

    use super::check_text;
    use crate::cli::Cli;

    fn problems(text: &str) -> Vec<u32> {
        let mut cli = Cli::command();
        cli.build();
        check_text(&cli, text)
            .into_iter()
            .map(|(line, _)| line)
            .collect()
    }

    #[test]
    fn existing_commands_and_flags_pass() {
        let text = "Run `cargo xtask verify --stage lint` and `cargo xtask tidy --file <path>`.\n\
                    `cargo xtask runs stop`, `cargo xtask new audit-row --doc x --area a --sev Low t`, `cargo xtask --help`\n\
                    `cargo xtask verify --suite groq-suite --filter <text> && cargo xtask ready`\n\
                    ```sh\ncargo xtask testdb up\n```\n\
                    `target/debug/xtask tidy`, `xtask::lock`, `cargo build -p xtask`\n\
                    `eval \"$(cargo xtask testdb env)\"`, `cargo xtask new crate|module|decision`\n";
        assert_eq!(problems(text), Vec::<u32>::new());
    }

    #[test]
    fn a_removed_subcommand_or_flag_fails() {
        let text = "`cargo xtask bridge`\n`cargo xtask verify --nope`\nok\n\
                    ```\ncargo xtask check\n```\n`cargo xtask runs halt`\n\
                    `cargo xtask new crate|endpoint`\n";
        assert_eq!(problems(text), [1, 2, 5, 7, 8]);
    }

    #[test]
    fn a_missing_required_flag_fails_unless_the_doc_elides_words() {
        assert_eq!(problems("`cargo xtask worktrees prune`\n"), [1]);
        assert_eq!(
            problems(
                "`cargo xtask worktrees prune --base m1`, `cargo xtask worktrees prune --base <b>`\n\
                 `cargo xtask worktrees prune …`, `cargo xtask worktrees prune --help`\n"
            ),
            Vec::<u32>::new()
        );
    }

    #[test]
    fn the_message_names_the_command_and_the_fix() {
        let mut cli = Cli::command();
        cli.build();
        let (_, message) = check_text(&cli, "`cargo xtask runs halt`").remove(0);
        assert!(
            message.contains("`cargo xtask runs` has no subcommand `halt`"),
            "{message}"
        );
        assert!(message.contains("cargo xtask runs --help"), "{message}");
    }
}
