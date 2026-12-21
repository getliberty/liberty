//! Command-line parsing and local commands that need no services.
//! `harness` runs the built binary for all one-shot CLI tests; `hook`
//! runs `liberty hook allow-network`, `index` runs `liberty index`, both
//! against PostgreSQL.

pub(crate) mod harness;
mod hook;
mod index;

use harness::invoke as liberty;

#[test]
fn help_lists_every_command() {
    let output = liberty(&["--help"]);
    assert!(output.status.success(), "{output:?}");
    let help = String::from_utf8_lossy(&output.stdout);
    for command in [
        "serve",
        "migrate",
        "index",
        "mcp",
        "seed",
        "token",
        "role",
        "key",
        "hook",
        "sanity",
        "env",
        "dev-login-secret",
    ] {
        assert!(help.contains(command), "`{command}` missing from:\n{help}");
    }
}

#[test]
fn a_malformed_serve_flag_is_a_usage_error_naming_the_flag() {
    let output = liberty(&["serve", "--max-body-bytes", "lots"]);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("--max-body-bytes"), "{stderr}");
}

/// No token holds the anonymous role (or an unknown one): refused before
/// anything connects, naming the roles that exist.
#[test]
fn token_create_refuses_a_role_no_token_holds() {
    for role in ["anonymous", "owner"] {
        let output = liberty(&[
            "token",
            "create",
            "--project",
            "p1",
            "--role",
            role,
            "--label",
            "ci",
            "--database-url",
            "postgres://u@127.0.0.1:1/db",
        ]);
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("administrator, editor or viewer"),
            "{stderr}"
        );
    }
}

#[test]
fn dev_login_secret_prints_one_secret() {
    let output = liberty(&["dev-login-secret"]);
    assert!(
        output.status.success(),
        "secret generation failed: {}",
        output.status
    );
    let stdout = std::str::from_utf8(&output.stdout).expect("a UTF-8 secret");
    assert_eq!(stdout.lines().count(), 1);
    assert!(!stdout.trim().is_empty(), "an empty secret");
}

/// A malformed token id (here: a space and a slash, which no robot id
/// holds) is a usage error (exit 2) before anything connects: the
/// database URL names a port nothing listens on, which would fail with
/// exit 1 had it been asked.
#[test]
fn token_revoke_refuses_a_malformed_id_before_connecting() {
    let output = liberty(&[
        "token",
        "revoke",
        "--project",
        "p1",
        "not a/robot",
        "--database-url",
        "postgres://u@127.0.0.1:1/db",
    ]);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("not a/robot"), "{stderr}");
}

#[test]
fn role_set_refuses_invalid_role_name_before_connecting() {
    for bad in ["", "has space", "has.dot"] {
        let output = liberty(&[
            "role",
            "set",
            "--project",
            "p1",
            "--name",
            bad,
            "--title",
            "Bad",
            "--grants",
            r#"[{"filter":"true","permissions":["read"]}]"#,
            "--database-url",
            "postgres://u@127.0.0.1:1/db",
        ]);
        assert_eq!(output.status.code(), Some(2), "{bad:?}: {output:?}");
    }
}

#[test]
fn role_set_refuses_invalid_filter_and_builtin_role_before_connecting() {
    let bad_filter = liberty(&[
        "role",
        "set",
        "--project",
        "p1",
        "--name",
        "reviewer",
        "--title",
        "Reviewer",
        "--grants",
        r#"[{"filter":"_type ==","permissions":["read"]}]"#,
        "--database-url",
        "postgres://u@127.0.0.1:1/db",
    ]);
    assert_eq!(bad_filter.status.code(), Some(1), "{bad_filter:?}");
    let stderr = String::from_utf8_lossy(&bad_filter.stderr);
    assert!(stderr.contains("invalid GROQ grant filter"), "{stderr}");

    let builtin = liberty(&[
        "role",
        "set",
        "--project",
        "p1",
        "--name",
        "administrator",
        "--title",
        "Admin",
        "--grants",
        r#"[{"filter":"true","permissions":["read"]}]"#,
        "--database-url",
        "postgres://u@127.0.0.1:1/db",
    ]);
    assert_eq!(builtin.status.code(), Some(1), "{builtin:?}");
    let stderr = String::from_utf8_lossy(&builtin.stderr);
    assert!(
        stderr.contains("cannot overwrite built-in role"),
        "{stderr}"
    );
}
