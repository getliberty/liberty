//! Tests for `SanityCliEnv` SSOT, shell escaping, ambient token scrubbing, and
//! `--help` env-value hiding.

use tempfile::TempDir;

use super::harness::{
    FOUR_KEYS, InstallSpec, eval_shell_vars, liberty, p, parse_env_output, stdout_utf8, write_mode,
};

#[test]
fn env_has_exactly_the_four_variables() {
    let tmp = TempDir::new().expect("tempdir");
    let tok = tmp.path().join("token");
    write_mode(&tok, "olsk_secret_token_value\n", 0o600);
    let home = tmp.path().join("iso-home");
    let spec = InstallSpec::new("https://Lake.Example.COM:443/", Some(&home), Some(&tok));

    let stdout = stdout_utf8(&spec.run_env(tmp.path(), &[]));
    assert_eq!(stdout.lines().count(), 4, "expected 4 exports:\n{stdout}");

    let shell_vars = eval_shell_vars(&stdout, &FOUR_KEYS, &[]);
    assert_eq!(
        shell_vars["SANITY_INTERNAL_ENV"],
        "https://lake.example.com"
    );
    assert_eq!(shell_vars["HOME"], p(&home));
    assert_eq!(shell_vars["SANITY_AUTH_TOKEN"], "olsk_secret_token_value");
    assert_eq!(shell_vars["SANITY_TELEMETRY_DISABLED"], "1");

    let run_stdout = stdout_utf8(&spec.run_sanity(Some("/usr/bin/env"), &[], tmp.path(), &[]));
    assert_eq!(parse_env_output(run_stdout.as_bytes()), shell_vars);
}

#[test]
fn env_shell_output_equals_wrapper_env() {
    let tmp = TempDir::new().expect("tempdir");
    let tricky_home = tmp.path().join("o'neill $HOME `id`; dir");
    let tok = tmp.path().join("tok");
    let tricky_token = "olsk_'$HOME'\"`echo pwn`\";|&";
    write_mode(&tok, &format!("{tricky_token}\n"), 0o600);
    let spec = InstallSpec::new("https://lake.example:8443/", Some(&tricky_home), Some(&tok));

    let script = stdout_utf8(&spec.run_env(tmp.path(), &[]));
    let from_shell = eval_shell_vars(&script, &FOUR_KEYS, &[]);

    let run_stdout = stdout_utf8(&spec.run_sanity(Some("/usr/bin/env"), &[], tmp.path(), &[]));
    assert_eq!(from_shell, parse_env_output(run_stdout.as_bytes()));
    assert_eq!(from_shell["SANITY_AUTH_TOKEN"], tricky_token);
    assert_eq!(from_shell["HOME"], p(&tricky_home));
}

#[test]
fn env_without_token_file_unsets_ambient_token() {
    let tmp = TempDir::new().expect("tempdir");
    let home = tmp.path().join("iso-home");
    let spec = InstallSpec::new("https://lake.example", Some(&home), None);

    let script = stdout_utf8(&spec.run_env(tmp.path(), &[]));
    assert!(
        script.contains("unset SANITY_AUTH_TOKEN\n"),
        "expected unset line in:\n{script}"
    );
    let evaluated = eval_shell_vars(
        &script,
        &FOUR_KEYS,
        &[("SANITY_AUTH_TOKEN", "ambient-real-sanity-token")],
    );
    assert_eq!(
        evaluated["SANITY_AUTH_TOKEN"], "",
        "ambient token must be cleared"
    );
    assert_eq!(evaluated["SANITY_INTERNAL_ENV"], "https://lake.example");
    assert_eq!(evaluated["HOME"], p(&home));
    assert_eq!(evaluated["SANITY_TELEMETRY_DISABLED"], "1");
}

#[test]
fn help_hides_env_values() {
    let tmp = TempDir::new().expect("tempdir");
    let envs = [
        ("LIBERTY_URL", "https://secret-url.internal"),
        ("LIBERTY_SANITY_HOME", "/secret/home/path"),
        ("LIBERTY_TOKEN_FILE", "/secret/token/file"),
        ("LIBERTY_SANITY_BIN", "/secret/sanity/bin"),
    ];
    for sub in ["env", "sanity"] {
        let help = stdout_utf8(&liberty(&[sub, "--help"], tmp.path(), &envs));
        for &(_, secret_val) in &envs {
            assert!(
                !help.contains(secret_val),
                "`liberty {sub} --help` echoed env value `{secret_val}`:\n{help}"
            );
        }
    }
}
