//! Security regression tests for `liberty sanity` / `liberty env`:
//! HTTPS enforcement, URL secret redaction, `0700` home isolation & symlink
//! defenses, and `0600` token-file trust rules.

use std::fs;
use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::path::PathBuf;
use std::process::Command;

use tempfile::TempDir;

use super::harness::{InstallSpec, eval_shell_vars, liberty, p, stdout_utf8, write_mode};

#[test]
fn http_install_is_refused_with_next_step() {
    let tmp = TempDir::new().expect("tempdir");
    for bad in [
        "http://lake.example.com",
        "http://127.0.0.1:3333",
        "http://localhost:3333",
    ] {
        for sub in ["env", "sanity"] {
            let out = liberty(&[sub, "--url", bad], tmp.path(), &[]);
            assert!(!out.status.success(), "{sub} accepted {bad}");
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(stderr.contains("https://"), "{bad}: {stderr}");
            let lower = stderr.to_lowercase();
            assert!(lower.contains("tls") || lower.contains("proxy"), "{stderr}");
        }
    }

    // Query/fragment secrets on an http:// URL must never be echoed to stderr.
    let secret_query = liberty(
        &[
            "env",
            "--url",
            "http://lake.example/?token=SECRET_VALUE#frag",
        ],
        tmp.path(),
        &[],
    );
    assert!(!secret_query.status.success());
    let stderr = String::from_utf8_lossy(&secret_query.stderr);
    assert!(stderr.contains("https://"), "{stderr}");
    assert!(
        !stderr.contains("SECRET_VALUE"),
        "query secret leaked: {stderr}"
    );
    assert!(!stderr.contains("frag"), "fragment leaked: {stderr}");

    // Non-root paths on https:// URLs are refused so installs never collide on default HOME.
    let subpath = liberty(
        &["env", "--url", "https://lake.example/subpath"],
        tmp.path(),
        &[],
    );
    assert!(!subpath.status.success());
    let stderr = String::from_utf8_lossy(&subpath.stderr);
    assert!(stderr.contains("path"), "{stderr}");
}

#[test]
fn home_is_isolated_per_install_0700() {
    let tmp = TempDir::new().expect("tempdir");
    let xdg = tmp.path().join("xdg");
    let envs = [("XDG_CONFIG_HOME", p(&xdg))];

    let a_s = stdout_utf8(
        &InstallSpec::new("https://alpha.example", None, None).run_env(tmp.path(), &envs),
    );
    let b_s = stdout_utf8(
        &InstallSpec::new("https://beta.example", None, None).run_env(tmp.path(), &envs),
    );
    let a_home = PathBuf::from(&eval_shell_vars(&a_s, &["HOME"], &[])["HOME"]);
    let b_home = PathBuf::from(&eval_shell_vars(&b_s, &["HOME"], &[])["HOME"]);
    assert_ne!(a_home, b_home, "distinct installs must isolate HOME");
    for dir in [&a_home, &b_home] {
        let mode = fs::metadata(dir).expect("home exists").permissions().mode() & 0o7777;
        assert_eq!(mode, 0o700, "home {} has mode {mode:04o}", dir.display());
    }

    // Looser permissions (0755) and special bits (sticky 1700) are refused.
    for bad_mode in [0o755, 0o1700] {
        let bad_dir = tmp.path().join(format!("bad-home-{bad_mode:o}"));
        fs::create_dir(&bad_dir).expect("mkdir");
        fs::set_permissions(&bad_dir, fs::Permissions::from_mode(bad_mode)).expect("chmod");
        let refused = InstallSpec::new("https://alpha.example", Some(&bad_dir), None)
            .run_env(tmp.path(), &[]);
        assert!(
            !refused.status.success(),
            "mode {bad_mode:04o} must be refused"
        );
        assert!(String::from_utf8_lossy(&refused.stderr).contains("chmod 700"));
    }

    // Relative `$HOME` is ignored when deriving default isolated HOME.
    let rel_home = liberty(
        &["env", "--url", "https://alpha.example"],
        tmp.path(),
        &[("HOME", "relative/home")],
    );
    assert!(
        !rel_home.status.success(),
        "relative HOME must not derive default"
    );

    // Symlinked `--home` is refused even with trailing `/` or `/.`.
    let real_target = tmp.path().join("real-target");
    fs::create_dir(&real_target).expect("mkdir target");
    fs::set_permissions(&real_target, fs::Permissions::from_mode(0o700)).expect("chmod 700");
    let sym = tmp.path().join("home-link");
    symlink(&real_target, &sym).expect("symlink");
    for variant in [
        p(&sym).to_owned(),
        format!("{}/", p(&sym)),
        format!("{}/.", p(&sym)),
    ] {
        let out = liberty(
            &["env", "--url", "https://alpha.example", "--home", &variant],
            tmp.path(),
            &[],
        );
        assert!(
            !out.status.success(),
            "symlinked --home `{variant}` must be refused"
        );
    }
}

#[test]
fn token_file_refused_unless_0600() {
    let tmp = TempDir::new().expect("tempdir");
    let home = tmp.path().join("home");

    for bad_mode in [0o644, 0o640, 0o604, 0o610, 0o601] {
        let tok = tmp.path().join(format!("bad-{bad_mode:o}"));
        write_mode(&tok, "olsk_test_secret_123\n", bad_mode);
        let out = InstallSpec::new("https://lake.example", Some(&home), Some(&tok))
            .run_env(tmp.path(), &[]);
        assert!(!out.status.success(), "mode {bad_mode:04o} must be refused");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("chmod 600"), "{stderr}");
        assert!(!stderr.contains("olsk_test_secret_123"), "token leaked!");
    }

    for good_mode in [0o600, 0o400] {
        let tok = tmp.path().join(format!("good-{good_mode:o}"));
        write_mode(&tok, "olsk_good_token\r\n", good_mode);
        let out = InstallSpec::new("https://lake.example", Some(&home), Some(&tok))
            .run_env(tmp.path(), &[]);
        assert!(out.status.success(), "mode {good_mode:04o} failed: {out:?}");
    }

    // Empty token, directory, oversize (> 16 KiB), FIFO (non-blocking), and symlink trust policy.
    let empty_tok = tmp.path().join("empty");
    write_mode(&empty_tok, "   \n", 0o600);
    assert!(
        !InstallSpec::new("https://lake.example", Some(&home), Some(&empty_tok))
            .run_env(tmp.path(), &[])
            .status
            .success()
    );

    let dir_tok = tmp.path().join("dir-tok");
    fs::create_dir(&dir_tok).expect("mkdir");
    fs::set_permissions(&dir_tok, fs::Permissions::from_mode(0o600)).expect("chmod");
    assert!(
        !InstallSpec::new("https://lake.example", Some(&home), Some(&dir_tok))
            .run_env(tmp.path(), &[])
            .status
            .success()
    );

    let big_tok = tmp.path().join("big-tok");
    write_mode(&big_tok, &"a".repeat(16 * 1024 + 1), 0o600);
    assert!(
        !InstallSpec::new("https://lake.example", Some(&home), Some(&big_tok))
            .run_env(tmp.path(), &[])
            .status
            .success()
    );

    let fifo = tmp.path().join("tok.fifo");
    let mkfifo = Command::new("/usr/bin/mkfifo")
        .args(["-m", "600", p(&fifo)])
        .status()
        .expect("mkfifo");
    assert!(mkfifo.success());
    assert!(
        !InstallSpec::new("https://lake.example", Some(&home), Some(&fifo))
            .run_env(tmp.path(), &[])
            .status
            .success()
    );

    let sym_good = tmp.path().join("sym-good");
    symlink(tmp.path().join("good-600"), &sym_good).expect("symlink good");
    assert!(
        InstallSpec::new("https://lake.example", Some(&home), Some(&sym_good))
            .run_env(tmp.path(), &[])
            .status
            .success()
    );

    let sym_bad = tmp.path().join("sym-bad");
    symlink(tmp.path().join("bad-644"), &sym_bad).expect("symlink bad");
    let bad_out = InstallSpec::new("https://lake.example", Some(&home), Some(&sym_bad))
        .run_env(tmp.path(), &[]);
    assert!(!bad_out.status.success(), "symlink to 0644 must be refused");
    assert!(String::from_utf8_lossy(&bad_out.stderr).contains("chmod 600"));
}
