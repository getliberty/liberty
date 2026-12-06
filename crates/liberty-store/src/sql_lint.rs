//! The one SQL extractor of the store's source-scanning lint tests
//! (decision `2026-12-12-sql-structure-rules`, rule 10): every `.rs` and
//! `.sql` file under `src/`, and the SQL each holds. The rules that read it
//! live beside what they guard (`catalog::datasets`: no statement reads the
//! `datasets` table, `locks`: advisory locks go through the registry).

use std::path::{Path, PathBuf};

/// Blanks `ch`, keeping a newline so line numbers stay the file's.
fn blank(ch: char, out: &mut String) {
    out.push(if ch == '\n' { '\n' } else { ' ' });
}

/// The SQL a `.rs` file holds: its string literals (plain and raw),
/// with comments and code blanked.
pub(crate) fn literals(text: &str) -> String {
    let c: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < c.len() {
        let raw = (c[i] == 'r' && (i == 0 || !c[i - 1].is_alphanumeric()))
            .then(|| c[i + 1..].iter().take_while(|&&ch| ch == '#').count())
            .filter(|&hashes| c.get(i + 1 + hashes) == Some(&'"'));
        if let Some(hashes) = raw {
            let close: Vec<char> = std::iter::once('"')
                .chain(std::iter::repeat_n('#', hashes))
                .collect();
            i += hashes + 2;
            while i < c.len() && !c[i..].starts_with(&close) {
                out.push(c[i]);
                i += 1;
            }
            i += close.len();
        } else if c[i] == '"' {
            i += 1;
            while i < c.len() && c[i] != '"' {
                if c[i] == '\\' {
                    i += 1;
                    blank(c[i], &mut out);
                } else {
                    out.push(c[i]);
                }
                i += 1;
            }
            i += 1;
        } else if c[i] == '/' && c.get(i + 1) == Some(&'/') {
            while i < c.len() && c[i] != '\n' {
                i += 1;
            }
            continue;
        } else if c[i] == '\'' && c.get(i + 1) == Some(&'\\') {
            i += 3 + c[i + 3..].iter().position(|&ch| ch == '\'').unwrap() + 1;
        } else if c[i] == '\'' && c.get(i + 2) == Some(&'\'') {
            i += 3;
        } else {
            blank(c[i], &mut out);
            i += 1;
            continue;
        }
        out.push(' ');
    }
    out
}

/// The SQL of a source file: a `.sql` file without its `--` comments,
/// or the string literals of a `.rs` file's product code (before its
/// trailing test module).
pub(crate) fn sql_of(name: &str, text: &str) -> String {
    if Path::new(name).extension().is_some_and(|ext| ext == "sql") {
        let lines = text.lines().map(|line| line.split("--").next().unwrap());
        return lines.collect::<Vec<_>>().join("\n");
    }
    literals(text.split("\n#[cfg(test)]\nmod tests {").next().unwrap())
}

pub(crate) fn src() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src")
}

/// Every `.rs` and `.sql` file under `dir`: its path below `src/` and
/// its text.
pub(crate) fn sources(dir: &Path, into: &mut Vec<(String, String)>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            sources(&path, into);
        } else if path
            .extension()
            .is_some_and(|ext| ext == "rs" || ext == "sql")
        {
            let name = path.strip_prefix(src()).unwrap().to_string_lossy();
            let text = std::fs::read_to_string(&path).unwrap();
            into.push((name.into_owned(), text));
        }
    }
}
