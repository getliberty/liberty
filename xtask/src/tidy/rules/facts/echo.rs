//! The `fact-echo` rule: no tracked file holds a registered fact's value
//! outside its home. Rust files are read without their test
//! code and comment lines; every other tracked text file line by line,
//! except the `[[exempt-key]]` items of the registry.

use anyhow::Context as _;
use camino::Utf8Path;

use super::registry::{FACTS_PATH, Fact, Registry, exempt_lines, exempts, loosened, values};
use crate::tidy::model::{Model, Tracked};
use crate::tidy::rules::TidyRule;
use crate::tidy::{Finding, Rule};

/// `fact-echo`.
pub(crate) struct FactEcho;

impl TidyRule for FactEcho {
    fn id(&self) -> &'static str {
        "fact-echo"
    }

    fn description(&self) -> &'static str {
        "every fact registered in .config/facts.toml has one home; no other tracked file repeats its value"
    }

    fn check(&self, model: &Model) -> anyhow::Result<Vec<Finding>> {
        fact_echo(model, Some(&model.base))
    }
}

/// Every echo of a registered fact outside its home, and (with a `base`)
/// registry loosening versus it.
pub(super) fn fact_echo(model: &Model, base: Option<&str>) -> anyhow::Result<Vec<Finding>> {
    let Some(text) = model.files.text(FACTS_PATH.into())? else {
        return Ok(Vec::new());
    };
    let registry: Registry =
        toml::from_str(&text).with_context(|| format!("parsing {FACTS_PATH}"))?;
    let mut findings = match base {
        Some(base) => loosened(&model.history, base, &registry)?,
        None => Vec::new(),
    };
    let facts = registry
        .fact
        .iter()
        .map(|fact| Ok((fact, home_values(model, fact)?)))
        .collect::<anyhow::Result<Vec<_>>>()?;

    for tracked in model.tracked()? {
        let (path, lines) = checked_lines(&tracked);
        if path == FACTS_PATH || registry.exempt.iter().any(|e| exempts(e, path.as_str())) {
            continue;
        }
        let text = match tracked {
            Tracked::Rust(file) => &file.text,
            Tracked::Text(file) => &file.text,
        };
        let skipped = exempt_lines(&registry.exempt_key, path.as_str(), text)?;
        for (number, line) in lines.iter().filter(|(n, _)| !skipped.contains(n)) {
            for (fact, values) in &facts {
                if path == fact.home {
                    continue;
                }
                if let Some(value) = values.iter().find(|v| echoes(line, v)) {
                    findings.push(
                        Finding::error(
                            path,
                            Rule::FactEcho,
                            format!(
                                "`{value}` is the fact `{}`; read it from {} instead of repeating it",
                                fact.name, fact.home
                            ),
                        )
                        .at_line(*number),
                    );
                }
            }
        }
    }
    Ok(findings)
}

/// The values of `fact`, read from its home; an error when it has none.
fn home_values(model: &Model, fact: &Fact) -> anyhow::Result<Vec<String>> {
    let home = Utf8Path::new(&fact.home);
    let values = if home.extension() == Some("rs") {
        let parsed = model.rust_file_or_parse(home)?;
        values(fact, Some(&parsed), &parsed.text)?
    } else {
        let text = model
            .files
            .required(home)
            .with_context(|| format!("reading the home of fact `{}`", fact.name))?;
        values(fact, None, &text)?
    };
    anyhow::ensure!(
        !values.is_empty(),
        "fact `{}` has no values in {}; fix {FACTS_PATH}",
        fact.name,
        fact.home
    );
    Ok(values)
}

/// The path of `tracked` and its numbered lines that may echo a fact: a
/// Rust file's lines outside test code and comments, every line of any
/// other text file.
fn checked_lines<'t>(tracked: &Tracked<'t>) -> (&'t Utf8Path, Vec<(u32, &'t str)>) {
    match tracked {
        Tracked::Rust(file) => (
            &file.path,
            file.lines()
                .filter(|(n, line)| !file.is_test_line(*n) && !line.trim_start().starts_with("//"))
                .collect(),
        ),
        Tracked::Text(file) => (&file.path, (1..).zip(file.text.lines()).collect()),
    }
}

/// Whether `c` can continue a name: `[A-Za-z0-9_-]`.
fn is_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}

/// Whether `line` holds `value` as a whole word. A number is whole when no
/// digit touches it (`17350` holds no `7350`, but `:-55432` and `-p55432`
/// hold `55432`); a name is whole where no name character (`[A-Za-z0-9_-]`)
/// continues it (`liberty-dev-token` holds no `liberty-dev`). Only an
/// edge of the value that is itself such a character needs a boundary.
fn echoes(line: &str, value: &str) -> bool {
    let joins: fn(char) -> bool = if value.chars().all(|c| c.is_ascii_digit()) {
        |c| c.is_ascii_digit()
    } else {
        is_name_char
    };
    let open_start = value.chars().next().is_some_and(joins);
    let open_end = value.chars().next_back().is_some_and(joins);
    line.match_indices(value).any(|(at, _)| {
        let before = line[..at].chars().next_back();
        let after = line[at + value.len()..].chars().next();
        let joins_before = open_start && before.is_some_and(joins);
        let joins_after = open_end && after.is_some_and(joins);
        !joins_before && !joins_after
    })
}

#[cfg(test)]
mod tests {
    use super::{echoes, fact_echo};

    /// A value is echoed only as a whole word: one that merely starts or
    /// ends a longer identifier, number or name is another value.
    #[test]
    fn a_value_inside_a_longer_word_is_no_echo() {
        for (line, value) in [
            ("token = \"liberty-dev-token\"", "liberty-dev"),
            ("user = \"my_liberty-dev\"", "liberty-dev"),
            ("port = 17350", "7350"),
            ("port = 73501", "7350"),
        ] {
            assert!(!echoes(line, value), "{line}");
        }
        for (line, value) in [
            ("provider = \"liberty-dev\"", "liberty-dev"),
            ("url = \"https://liberty-dev/x\"", "liberty-dev"),
            ("host = x.api.example.io", "api.example.io"),
            ("port = 7350", "7350"),
            ("h:7350/x", "7350"),
            ("${LIBERTY_PG_PORT:-55432}", "55432"),
            ("psql -p55432", "55432"),
            ("port_7350", "7350"),
        ] {
            assert!(echoes(line, value), "{line}");
        }
    }
    use crate::tidy::git_fixture::Repo;
    use crate::tidy::model::{Filter, Model};
    use crate::tidy::{Finding, Scope};

    fn check_fact_echo(
        root: &camino::Utf8Path,
        base: Option<&str>,
    ) -> anyhow::Result<Vec<Finding>> {
        let rev = base.unwrap_or("HEAD").to_owned();
        let model = Model::load(root, Scope::Fast, rev, Filter::Everything).unwrap();
        fact_echo(&model, base)
    }

    #[test]
    fn exempting_more_needs_a_decision() {
        let repo = Repo::new("main");
        let registry = |exempt: &str| {
            format!(
                "exempt = [{exempt}]\n[[fact]]\nname = \"s\"\nhome = \"h.rs\"\nrust-const = \"S\"\n"
            )
        };
        repo.write(".config/facts.toml", &registry(""));
        repo.write("h.rs", "const S: &str = \"value\";\n");
        let base = repo.commit();
        repo.write(".config/facts.toml", &registry("\"src/\""));
        let findings = check_fact_echo(repo.root(), Some(&base)).unwrap();
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert!(findings[0].message.contains("new exempt `src/`"));

        repo.write(
            "docs/decisions/2026-12-04-other.md",
            "# about something else\n",
        );
        let findings = check_fact_echo(repo.root(), Some(&base)).unwrap();
        assert_eq!(
            findings.len(),
            1,
            "a decision that does not name it: {findings:?}"
        );
        repo.write(
            "docs/decisions/2026-12-04-exempt-src.md",
            "# exempt `src/`\n",
        );
        assert_eq!(check_fact_echo(repo.root(), Some(&base)).unwrap(), vec![]);
    }

    #[test]
    fn an_exempt_key_exempts_only_that_line() {
        let repo = Repo::new("main");
        repo.write(
            ".config/facts.toml",
            concat!(
                "[[exempt-key]]\nfile = \"config.toml\"\nkey = \"env.URL\"\n",
                "[[fact]]\nname = \"port\"\nhome = \"devenv.toml\"\ntoml-key = \"*.port\"\n",
            ),
        );
        repo.write("devenv.toml", "[pg]\nport = 55432\n[server]\nport = 7350\n");
        repo.write(
            "config.toml",
            "[env]\nURL = \"pg://h:55432/x\"\nOTHER = \"h:7350\"\n[alias]\nURL = \"55432\"\n",
        );
        let findings = check_fact_echo(repo.root(), None).unwrap();
        let lines: Vec<_> = findings.iter().map(|f| (f.path.as_str(), f.line)).collect();
        assert_eq!(lines, [("config.toml", Some(3)), ("config.toml", Some(5))]);

        // A look-alike line inside another key's multi-line string is that
        // key's value, not the exempt item; a multi-line exempt value is
        // exempt on every line.
        repo.write(
            "config.toml",
            "[env]\nNOTE = \"\"\"\nURL = \"pg://h:55432/x\"\n\"\"\"\nURL = \"\"\"\npg://h:55432/x\"\"\"\n",
        );
        let findings = check_fact_echo(repo.root(), None).unwrap();
        let lines: Vec<_> = findings.iter().map(|f| (f.path.as_str(), f.line)).collect();
        assert_eq!(lines, [("config.toml", Some(3))]);
    }

    #[test]
    fn rejects_fact_values_outside_their_home() {
        let repo = Repo::new("main");
        repo.write(
            ".config/facts.toml",
            concat!(
                "exempt = [\"docs/research/\", \"notes.md\"]\n",
                "[[fact]]\nname = \"suffixes\"\nhome = \"src/hosts.rs\"\nrust-const = \"SUFFIXES\"\n",
                "[[fact]]\nname = \"dev port\"\nhome = \"devenv.toml\"\ntoml-key = \"server.port\"\n",
            ),
        );
        repo.write(
            "src/hosts.rs",
            "pub const SUFFIXES: &[&str] = &[\"api.example.io\"];\n",
        );
        repo.write("devenv.toml", "[server]\nport = 7350\n");
        repo.write(
            "src/server.rs",
            "const A: &str = \"x.api.example.io\";\nconst B: u32 = 17350;\nconst C: u32 = 7350;\n#[cfg(test)]\nmod tests {\n    const P: u32 = 7350;\n}\n",
        );
        repo.write("notes.md", "7350\n");
        repo.write("docs/notes.md", "7350\n");
        repo.write("docs/research/notes.md", "api.example.io on 7350\n");

        let findings = check_fact_echo(repo.root(), None).unwrap();
        let found: Vec<_> = findings.iter().map(|f| (f.path.as_str(), f.line)).collect();
        assert_eq!(
            found,
            [
                ("docs/notes.md", Some(1)),
                ("src/server.rs", Some(1)),
                ("src/server.rs", Some(3))
            ]
        );
    }
}
