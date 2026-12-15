//! Shared helpers for the `liberty sanity` / `liberty env` integration tests.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::process::{Command, Output};

pub(super) const FOUR_KEYS: [&str; 4] = [
    "SANITY_INTERNAL_ENV",
    "HOME",
    "SANITY_AUTH_TOKEN",
    "SANITY_TELEMETRY_DISABLED",
];

pub(super) fn p(path: &Path) -> &str {
    path.to_str().expect("utf8 path")
}

pub(super) fn liberty(args: &[&str], cwd: &Path, envs: &[(&str, &str)]) -> Output {
    let mut cmd = crate::cli::harness::command(args);
    cmd.current_dir(cwd).envs(envs.iter().copied());
    cmd.output().expect("liberty binary runs")
}

pub(super) struct InstallSpec<'a> {
    url: &'a str,
    home: Option<&'a Path>,
    tok: Option<&'a Path>,
}

impl<'a> InstallSpec<'a> {
    pub(super) fn new(url: &'a str, home: Option<&'a Path>, tok: Option<&'a Path>) -> Self {
        Self { url, home, tok }
    }

    fn base_args(&self, sub: &'a str) -> Vec<&'a str> {
        let mut args = vec![sub, "--url", self.url];
        if let Some(h) = self.home {
            args.extend(["--home", p(h)]);
        }
        if let Some(t) = self.tok {
            args.extend(["--token-file", p(t)]);
        }
        args
    }

    pub(super) fn run_env(&self, cwd: &Path, envs: &[(&str, &str)]) -> Output {
        liberty(&self.base_args("env"), cwd, envs)
    }

    pub(super) fn run_sanity(
        &self,
        bin: Option<&str>,
        pass: &[&str],
        cwd: &Path,
        envs: &[(&str, &str)],
    ) -> Output {
        let mut args = self.base_args("sanity");
        if let Some(b) = bin {
            args.extend(["--sanity-bin", b]);
        }
        if !pass.is_empty() {
            args.push("--");
            args.extend(pass);
        }
        liberty(&args, cwd, envs)
    }
}

pub(super) fn write_mode(path: &Path, contents: &str, mode: u32) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent dirs");
    }
    fs::write(path, contents).expect("write file");
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("chmod file");
}

pub(super) fn stdout_utf8(out: &Output) -> String {
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout.clone()).expect("utf8 stdout")
}

pub(super) fn eval_shell_vars(
    script: &str,
    keys: &[&str],
    initial_envs: &[(&str, &str)],
) -> BTreeMap<String, String> {
    let mut command = format!("set -e\n{script}\n");
    for key in keys {
        writeln!(command, "printf '%s\\0%s\\0' '{key}' \"${key}\"").expect("fmt");
    }
    let mut cmd = Command::new("/bin/sh");
    cmd.args(["-c", &command]).env_clear();
    for &(key, value) in initial_envs {
        cmd.env(key, value);
    }
    let output = cmd.output().expect("sh");
    assert!(output.status.success(), "{output:?}");
    let parts: Vec<&[u8]> = output.stdout.split(|&b| b == 0).collect();
    parts
        .as_chunks::<2>()
        .0
        .iter()
        .map(|[k, v]| {
            let k = String::from_utf8(k.to_vec()).expect("utf8 key");
            let v = String::from_utf8(v.to_vec()).expect("utf8 value");
            (k, v)
        })
        .collect()
}

pub(super) fn parse_env_output(bytes: &[u8]) -> BTreeMap<String, String> {
    String::from_utf8(bytes.to_vec())
        .expect("utf8 env output")
        .lines()
        .filter_map(|line| line.split_once('='))
        // macOS CoreFoundation injects `__CF_USER_TEXT_ENCODING` into IOKit-linked binaries.
        .filter(|(k, _)| *k != "__CF_USER_TEXT_ENCODING")
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect()
}
