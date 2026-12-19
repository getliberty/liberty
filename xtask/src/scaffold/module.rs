//! `new module <crate>::<area>::<name>`: one file with a test-module stub,
//! declared in its parent table of contents (a crate root, file module, or `mod.rs`,
//! created when missing).

use camino::Utf8Path;

use super::file::{add_mod_line, create, is_name, render};

const MODULE: &str = include_str!("templates/module.rs.tmpl");

/// Creates the module at `path` (`<crate>::<segment>::…`, crate without the
/// `liberty-` prefix) below `root`.
pub(super) fn new_module(root: &Utf8Path, path: &str) -> anyhow::Result<()> {
    let segments: Vec<&str> = path.split("::").collect();
    let (krate, modules) = segments
        .split_first()
        .filter(|(_, modules)| !modules.is_empty())
        .ok_or_else(|| anyhow::anyhow!("expected `<crate>::<module>`, e.g. `groq::value::key`"))?;
    anyhow::ensure!(
        modules.iter().all(|m| is_name(m, '_')),
        "module names are snake_case nouns: `{path}`"
    );
    let src = match *krate {
        "xtask" => root.join("xtask/src"),
        _ => root.join(format!("crates/liberty-{krate}/src")),
    };
    let mut toc = [src.join("lib.rs"), src.join("main.rs")]
        .into_iter()
        .find(|file| file.is_file())
        .ok_or_else(|| anyhow::anyhow!("no crate root at {src}/lib.rs or {src}/main.rs"))?;
    let mut dir = src;
    let (name, areas) = modules
        .split_last()
        .ok_or_else(|| anyhow::anyhow!("missing module name"))?;
    for area in areas {
        add_mod_line(&toc, area)?;
        dir = dir.join(area);
        let file = dir.with_extension("rs");
        toc = if file.is_file() {
            file
        } else {
            dir.join("mod.rs")
        };
        if !toc.exists() {
            create(
                &toc,
                &format!("//! FIXME(scaffold): what the `{area}` area holds.\n"),
            )?;
        }
    }
    create(
        &dir.join(format!("{name}.rs")),
        &render(MODULE, &[("name", name)]),
    )?;
    add_mod_line(&toc, name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xtask_modules_live_under_the_tooling_root() {
        let temp = tempfile::tempdir().unwrap();
        let root = Utf8Path::from_path(temp.path()).unwrap();
        let src = root.join("xtask/src");
        create(&src.join("lib.rs"), "//! Tasks.\n").unwrap();
        new_module(root, "xtask::example").unwrap();
        assert!(src.join("example.rs").is_file());
    }

    #[test]
    fn binary_with_a_visible_file_module_gets_one_child_in_place() {
        let temp = tempfile::tempdir().unwrap();
        let root = Utf8Path::from_path(temp.path()).unwrap();
        let src = root.join("crates/liberty-example/src");
        let main = src.join("main.rs");
        let parent = src.join("cli.rs");
        let entry = "pub(crate) mod cli;\nfn main() {}\n";
        create(&main, entry).unwrap();
        create(&parent, "//! CLI.\n").unwrap();
        new_module(root, "example::cli::serve").unwrap();
        assert_eq!(std::fs::read_to_string(main).unwrap(), entry);
        assert!(
            std::fs::read_to_string(parent)
                .unwrap()
                .contains("mod serve;")
        );
        assert!(src.join("cli/serve.rs").is_file());
        assert!(!src.join("cli/mod.rs").exists());
    }
}
