//! Writing scaffold output: names are checked, new files never overwrite, and
//! `mod` lines go into an existing table of contents in sorted position.

use anyhow::Context as _;
use camino::Utf8Path;

/// Whether `name` is lowercase ASCII words joined by `separator` (`-` for
/// crates and decision slugs, `_` for modules).
pub(super) fn is_name(name: &str, separator: char) -> bool {
    !name.is_empty()
        && !name.starts_with(separator)
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == separator)
}

/// `template` with every `{key}` replaced by its value.
pub(super) fn render(template: &str, values: &[(&str, &str)]) -> String {
    values
        .iter()
        .fold(template.to_owned(), |text, (key, value)| {
            text.replace(&format!("{{{key}}}"), value)
        })
}

/// Creates `path` (and its directories) with `text`; an existing file is an error.
pub(super) fn create(path: &Utf8Path, text: &str) -> anyhow::Result<()> {
    anyhow::ensure!(!path.exists(), "{path} already exists; pick another name");
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {dir}"))?;
    }
    std::fs::write(path, text).with_context(|| format!("writing {path}"))
}

fn module_name(line: &str) -> Option<&str> {
    let declaration = if let Some(visible) = line.strip_prefix("pub(") {
        visible.split_once(") ")?.1
    } else {
        line.strip_prefix("pub ").unwrap_or(line)
    };
    declaration.strip_prefix("mod ")?.strip_suffix(';')
}

/// Adds `mod <name>;` to the table of contents at `toc`, in sorted position
/// among its `mod` lines (rustfmt order; at the end if it has none), and a
/// module-map line to fill in at the end of its `//!` header, unless the
/// `mod` line is already there.
pub(super) fn add_mod_line(toc: &Utf8Path, name: &str) -> anyhow::Result<()> {
    let text = std::fs::read_to_string(toc).with_context(|| format!("reading {toc}"))?;
    let line = format!("mod {name};");
    let mut lines: Vec<&str> = text.lines().collect();
    let mods: Vec<_> = lines
        .iter()
        .enumerate()
        .filter_map(|(i, line)| module_name(line).map(|name| (i, name)))
        .collect();
    if mods.iter().any(|(_, existing)| *existing == name) {
        return Ok(());
    }
    let at = mods
        .iter()
        .find(|(_, existing)| *existing > name)
        .map(|(i, _)| *i)
        .or_else(|| mods.last().map(|(i, _)| i + 1))
        .unwrap_or(lines.len());
    lines.insert(at, &line);
    // The module map (tidy `module-map`): one line per child, after the `//!` header.
    let map_line = format!("//! - `{name}`: FIXME(scaffold): what `{name}` owns.");
    let header_end = lines.iter().take_while(|l| l.starts_with("//!")).count();
    lines.insert(header_end, &map_line);
    std::fs::write(toc, lines.join("\n") + "\n").with_context(|| format!("writing {toc}"))
}

#[cfg(test)]
mod tests {
    use camino::Utf8Path;
    use tempfile::TempDir;

    use super::{add_mod_line, create, is_name, render};

    #[test]
    fn render_fills_every_placeholder() {
        assert_eq!(render("{a}-{b}-{a}", &[("a", "x"), ("b", "y")]), "x-y-x");
    }

    #[test]
    fn mod_line_goes_in_sorted_position_once() {
        let dir = TempDir::new().unwrap();
        let toc = Utf8Path::from_path(dir.path()).unwrap().join("lib.rs");
        std::fs::write(&toc, "//! Docs.\n\nmod b;\nmod d;\n\npub use b::B;\n").unwrap();
        for name in ["c", "c", "a", "e"] {
            add_mod_line(&toc, name).unwrap();
        }
        let text = std::fs::read_to_string(&toc).unwrap();
        let map = |name: &str| format!("//! - `{name}`: FIXME(scaffold): what `{name}` owns.\n");
        assert_eq!(
            text,
            format!(
                "//! Docs.\n{}{}{}\nmod a;\nmod b;\nmod c;\nmod d;\nmod e;\n\npub use b::B;\n",
                map("c"),
                map("a"),
                map("e")
            )
        );
        assert!(create(&toc, "").is_err());
    }

    #[test]
    fn names_are_lowercase_words() {
        assert!(is_name("object-store", '-') && is_name("query_plan", '_'));
        for bad in ["", "-a", "Wire", "a_b", "a b"] {
            assert!(!is_name(bad, '-'), "{bad}");
        }
    }
}
