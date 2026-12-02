use camino::{Utf8Path, Utf8PathBuf};

use super::{DevCertificate, INSTALL, issue_command, issue_with, names, tool};
use crate::devenv::DevEnv;

/// mkcert checks the Java trust store whenever `JAVA_HOME` is set and
/// fails when that JDK has no `cacerts`; every mkcert run here drops it.
#[test]
fn mkcert_runs_without_java_home() {
    let certificate = DevCertificate {
        cert: "/tls/localhost.pem".into(),
        key: "/tls/localhost-key.pem".into(),
    };
    let names = ["localhost".to_owned()];
    let issue = issue_command("mkcert".as_ref(), &certificate, &names);
    for command in [issue, tool("mkcert".as_ref())] {
        let java_home = command
            .get_envs()
            .find(|(name, _)| *name == "JAVA_HOME")
            .map(|(_, value)| value);
        assert_eq!(java_home, Some(None), "{command:?} must remove JAVA_HOME");
    }
}

/// A stand-in `mkcert` in `dir`: `-CAROOT` prints `ca_root`; otherwise it
/// records its arguments in `args.txt` and writes the `-cert-file` and
/// `-key-file` it is given, world-readable (as a careless tool might).
#[cfg(unix)]
fn fake_mkcert(dir: &Utf8Path, ca_root: &Utf8Path) -> Utf8PathBuf {
    use std::os::unix::fs::PermissionsExt as _;
    let script = format!(
        "#!/bin/sh\n\
         if [ \"$1\" = -CAROOT ]; then echo '{ca_root}'; exit 0; fi\n\
         echo \"$@\" > '{dir}/args.txt'\n\
         echo cert > \"$2\"; echo key > \"$4\"; chmod 644 \"$2\" \"$4\"\n"
    );
    let path = dir.join("mkcert");
    std::fs::write(&path, script).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

fn temp() -> (tempfile::TempDir, Utf8PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = Utf8PathBuf::from_path_buf(dir.path().to_owned()).unwrap();
    (dir, path)
}

#[test]
fn a_missing_mkcert_says_how_to_install_it() {
    let (_dir, root) = temp();

    let error = issue_with(&root.join("no-such-mkcert"), &root.join("tls"), &[]).unwrap_err();

    let message = format!("{error:#}");
    assert!(message.starts_with("mkcert is not installed"), "{message}");
    assert!(message.ends_with(INSTALL), "{message}");
    let expected = if cfg!(target_os = "macos") {
        "Run: brew install mkcert && mkcert -install"
    } else {
        "Install mkcert (https://github.com/FiloSottile/mkcert#installation), then run: mkcert -install"
    };
    assert_eq!(
        INSTALL.split_whitespace().collect::<Vec<_>>().join(" "),
        expected
    );
}

#[cfg(unix)]
#[test]
fn an_uninstalled_mkcert_ca_says_how_to_install_it() {
    let (_dir, root) = temp();
    let mkcert = fake_mkcert(&root, &root.join("empty-ca-root"));

    let error = issue_with(&mkcert, &root.join("tls"), &[]).unwrap_err();

    let message = format!("{error:#}");
    assert!(
        message.starts_with("mkcert's local CA is not installed"),
        "{message}"
    );
    assert!(message.ends_with(INSTALL), "{message}");
    assert!(!root.join("tls").exists(), "nothing is issued without a CA");
}

#[cfg(unix)]
#[test]
fn the_certificate_covers_the_dev_hosts_and_its_key_is_private() {
    use std::os::unix::fs::PermissionsExt as _;
    let (_dir, root) = temp();
    let ca_root = root.join("ca");
    std::fs::create_dir(&ca_root).unwrap();
    std::fs::write(ca_root.join("rootCA.pem"), "ca").unwrap();
    let mkcert = fake_mkcert(&root, &ca_root);
    let mut env = DevEnv::defined().unwrap();
    env.identity.project = "proj1".to_owned();

    let certificate = issue_with(&mkcert, &root.join("tls"), &names(&env)).unwrap();

    let args = std::fs::read_to_string(root.join("args.txt")).unwrap();
    assert_eq!(
        args.trim(),
        format!(
            "-cert-file {} -key-file {} localhost proj1.localhost 127.0.0.1 ::1",
            certificate.cert, certificate.key
        )
    );
    let mode = |path: &Utf8Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&certificate.key), 0o600);
    assert_eq!(mode(&root.join("tls")), 0o700);
    let env = certificate.server_env();
    assert_eq!(env[0], ("LIBERTY_TLS_CERT", certificate.cert.to_string()));
    assert_eq!(env[1], ("LIBERTY_TLS_KEY", certificate.key.to_string()));
}
