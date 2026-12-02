use camino::Utf8PathBuf;

use super::compile_cache::{CompileCache, classify, describe, wrapper_in};
use super::resolve::{TYPOS, search};

fn executable(dir: &Utf8PathBuf, name: &str) {
    use std::os::unix::fs::PermissionsExt as _;
    let path = dir.join(name);
    std::fs::write(&path, "#!/bin/sh\n").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn temp_dir() -> (tempfile::TempDir, Utf8PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let path = Utf8PathBuf::from_path_buf(tmp.path().to_owned()).unwrap();
    (tmp, path)
}

#[test]
fn a_tool_off_path_is_found_in_cargo_bin() {
    let (_a, on_path) = temp_dir();
    let (_b, cargo_bin) = temp_dir();
    executable(&cargo_bin, "typos");
    let found = search(
        TYPOS,
        Some(on_path.as_std_path().as_os_str()),
        Some(cargo_bin.clone()),
    );
    assert_eq!(found.unwrap(), cargo_bin.join("typos"));
    // PATH wins over cargo's bin directory.
    executable(&on_path, "typos");
    let found = search(
        TYPOS,
        Some(on_path.as_std_path().as_os_str()),
        Some(cargo_bin),
    );
    assert_eq!(found.unwrap(), on_path.join("typos"));
}

#[test]
fn a_missing_tool_says_how_to_install_it() {
    let (_a, empty) = temp_dir();
    let missing = search(TYPOS, None, Some(empty.clone())).unwrap_err();
    let text = missing.to_string();
    assert!(text.contains("cargo install --locked typos-cli"), "{text}");
    assert!(text.contains(empty.as_str()), "{text}");
}

#[test]
fn the_wrapper_is_read_from_cargo_config_and_sccache_is_recognised() {
    let text = "[build]\nrustc-wrapper = \"/opt/homebrew/bin/sccache\"\n";
    assert_eq!(
        wrapper_in(text).unwrap().as_deref(),
        Some("/opt/homebrew/bin/sccache")
    );
    assert_eq!(wrapper_in("[alias]\nx = \"run\"\n").unwrap(), None);
    assert!(wrapper_in("[build]\nrustc-wrapper = 3\n").is_err());
    let cache = classify(
        "/opt/homebrew/bin/sccache".into(),
        "~/.cargo/config.toml".into(),
    );
    assert!(matches!(cache, CompileCache::Sccache { .. }));
    assert!(matches!(
        classify("ccache".into(), "x".into()),
        CompileCache::Other { .. }
    ));
    let hint = describe(&CompileCache::None);
    assert!(
        hint.contains("brew install sccache") && hint.contains("rustc-wrapper"),
        "{hint}"
    );
}
