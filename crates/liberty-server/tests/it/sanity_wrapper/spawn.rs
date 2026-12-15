//! Tests for `sanity` binary discovery, argument passthrough, ambient token
//! scrubbing, and exit-code propagation.

use std::fs;

use tempfile::TempDir;

use super::harness::{InstallSpec, liberty, p, parse_env_output, stdout_utf8, write_mode};

#[test]
fn sanity_binary_found_local_then_path() {
    let tmp = TempDir::new().expect("tempdir");
    let workspace = tmp.path().join("workspace");
    let subdir = workspace.join("apps/studio");
    fs::create_dir_all(&subdir).expect("mkdir subdir");
    let path_dir = tmp.path().join("bin");
    let home = tmp.path().join("home");
    let spec = InstallSpec::new("https://lake.example", Some(&home), None);

    let local_bin = workspace.join("node_modules/.bin/sanity");
    write_mode(&local_bin, "#!/bin/sh\necho local-sanity\n", 0o755);
    write_mode(
        &path_dir.join("sanity"),
        "#!/bin/sh\necho path-sanity\n",
        0o755,
    );
    let path_env = format!("{}:/bin:/usr/bin", path_dir.display());
    let envs = [("PATH", path_env.as_str())];

    let from_sub = stdout_utf8(&spec.run_sanity(None, &["--version"], &subdir, &envs));
    assert_eq!(from_sub.trim(), "local-sanity");

    fs::remove_file(&local_bin).expect("remove local sanity");
    let from_path = stdout_utf8(&spec.run_sanity(None, &["--version"], &subdir, &envs));
    assert_eq!(from_path.trim(), "path-sanity");
}

#[test]
fn exit_code_is_passed_through() {
    let tmp = TempDir::new().expect("tempdir");
    let home = tmp.path().join("home");
    let fake = tmp.path().join("fake-sanity");
    write_mode(
        &fake,
        "#!/bin/sh\nprintf '%s\\n' \"$*\"\nexit \"$1\"\n",
        0o755,
    );
    let spec = InstallSpec::new("https://lake.example", Some(&home), None);
    let ambient = [("SANITY_AUTH_TOKEN", "ambient-token")];

    for expected in [0, 42] {
        let code = expected.to_string();
        let out = spec.run_sanity(Some(p(&fake)), &[&code, "--flag"], tmp.path(), &ambient);
        assert_eq!(out.status.code(), Some(expected), "{out:?}");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim(),
            format!("{code} --flag")
        );
    }

    // Passthrough works both with `-- --help` and without `--` for positional subcommands.
    let help_pass =
        stdout_utf8(&spec.run_sanity(Some(p(&fake)), &["0", "--help"], tmp.path(), &[]));
    assert_eq!(help_pass.trim(), "0 --help");

    let no_dash = stdout_utf8(&liberty(
        &[
            "sanity",
            "--url",
            "https://lake.example",
            "--home",
            p(&home),
            "--sanity-bin",
            p(&fake),
            "0",
            "cors",
            "list",
        ],
        tmp.path(),
        &[],
    ));
    assert_eq!(no_dash.trim(), "0 cors list");

    let scrubbed = stdout_utf8(&spec.run_sanity(Some("/usr/bin/env"), &[], tmp.path(), &ambient));
    assert!(!parse_env_output(scrubbed.as_bytes()).contains_key("SANITY_AUTH_TOKEN"));
}
