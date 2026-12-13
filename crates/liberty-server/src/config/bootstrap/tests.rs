//! Unit tests of `config/bootstrap.rs`.

use std::time::Instant;

use clap::Parser;

use super::*;

#[derive(Debug, Parser)]
struct Cli {
    #[command(flatten)]
    dev: DevConfig,
}

/// A 32-byte token of these tests (not the devenv's).
const TOKEN: &str = "test-token-0123456789abcdefghijk";

/// The dev user (values of these tests, not the devenv's).
const USER: [&str; 6] = [
    "--dev-user-id",
    "u1",
    "--dev-user-name",
    "Test User",
    "--dev-user-email",
    "u1@example.test",
];

const LOOPBACK: &str = "127.0.0.1:7350";

fn parse(args: &[&str]) -> Result<DevConfig, clap::Error> {
    let argv = std::iter::once("liberty").chain(args.iter().copied());
    Cli::try_parse_from(argv).map(|cli| cli.dev)
}

fn dev(args: &[&str]) -> DevConfig {
    parse(&USER.iter().chain(args).copied().collect::<Vec<_>>()).unwrap()
}

fn token() -> DevConfig {
    dev(&["--dev-token", TOKEN])
}

fn login() -> DevConfig {
    dev(&["--dev-login", "true"])
}

fn addr(text: &str) -> SocketAddr {
    text.parse().unwrap()
}

fn local() -> Vec<String> {
    vec![LOCAL_API_SUFFIX.to_owned()]
}

/// A login secret of these tests (not the devenv's).
const SECRET: &str = "test-login-secret-0123456789abcdef";

fn secret() -> LoginSecret {
    LoginSecret::new(SECRET.to_owned()).unwrap()
}

/// The token the dev login hands out.
fn handed_out(setup: DevSetup) -> String {
    let login = setup.dev_login.unwrap();
    let sid = login.issue(Instant::now()).unwrap();
    login
        .redeem(sid.as_str(), Instant::now())
        .unwrap()
        .expose()
        .to_owned()
}

#[test]
fn config_requires_loopback_for_dev_token() {
    for config in [token(), login()] {
        for loopback in [LOOPBACK, "[::1]:7350"] {
            assert!(config.setup(addr(loopback), &local()).is_ok(), "{loopback}");
        }
        for public in ["0.0.0.0:7350", "[::]:7350", "192.168.1.5:7350"] {
            let error = config.setup(addr(public), &local()).err();
            assert_eq!(
                error,
                Some(DevConfigError::PublicBind(addr(public))),
                "{public}"
            );
        }
    }
    let message = DevConfigError::PublicBind(addr("0.0.0.0:7350")).to_string();
    assert!(message.contains("LIBERTY_LISTEN"), "{message}");
    // Without dev mode a public bind is fine.
    assert!(dev(&[]).setup(addr("0.0.0.0:7350"), &local()).is_ok());
}

#[test]
fn dev_mode_serves_only_localhost_suffixes() {
    let below = vec!["localhost".to_owned(), "lake.localhost".to_owned()];
    assert!(token().setup(addr(LOOPBACK), &below).is_ok());
    for config in [token(), login()] {
        let sanity = liberty_wire::hosts::SANITY_API_SUFFIXES.iter().copied();
        for suffix in sanity.chain(["lake.test", "localhost.evil.test"]) {
            let suffixes = vec!["localhost".to_owned(), suffix.to_owned()];
            assert_eq!(
                config.setup(addr(LOOPBACK), &suffixes).err(),
                Some(DevConfigError::NonLocalSuffix(suffix.to_owned())),
                "{suffix}"
            );
        }
    }
    let suffixes = vec!["lake.test".to_owned()];
    assert!(dev(&[]).setup(addr(LOOPBACK), &suffixes).is_ok());
}

#[test]
fn short_or_unprintable_tokens_are_refused_at_parse() {
    for bad in ["short", "has space has space has space has", ""] {
        assert!(parse(&["--dev-token", bad]).is_err(), "{bad:?}");
    }
}

#[test]
fn the_dev_login_generates_a_token_per_start() {
    let first = handed_out(login().setup(addr(LOOPBACK), &local()).unwrap());
    let second = handed_out(login().setup(addr(LOOPBACK), &local()).unwrap());
    assert_ne!(first, second);
    assert!(first.len() >= DevToken::MIN_LEN);
    // A given token is the one handed out.
    let given = dev(&["--dev-token", TOKEN, "--dev-login", "true"]);
    assert_eq!(
        handed_out(given.setup(addr(LOOPBACK), &local()).unwrap()),
        TOKEN
    );
}

#[test]
fn the_dev_login_secret_is_given_or_generated_per_start() {
    let first = login().setup(addr(LOOPBACK), &local()).unwrap();
    let second = login().setup(addr(LOOPBACK), &local()).unwrap();
    let (first, second) = (first.login_secret.unwrap(), second.login_secret.unwrap());
    assert_ne!(first, second);
    assert!(first.expose().len() >= LoginSecret::MIN_LEN);
    let given = login()
        .setup_with(addr(LOOPBACK), &local(), Some(secret()))
        .unwrap();
    assert_eq!(given.login_secret.unwrap().expose(), SECRET);
    assert!(given.dev_login.unwrap().admits(SECRET));
    // Without the dev login there is no secret to print.
    assert!(
        token()
            .setup(addr(LOOPBACK), &local())
            .unwrap()
            .login_secret
            .is_none()
    );
}

#[test]
fn the_secret_is_no_flag_and_needs_the_login() {
    // Environment only: `ps` shows flags.
    assert!(parse(&["--dev-login-secret", SECRET]).is_err());
    let orphan = token().setup_with(addr(LOOPBACK), &local(), Some(secret()));
    let error = orphan.err().unwrap();
    assert_eq!(error, DevConfigError::SecretWithoutLogin);
    assert!(error.to_string().contains("LIBERTY_DEV_LOGIN"), "{error}");
    let bad = DevConfigError::Secret(LoginSecretError::TooShort).to_string();
    assert!(bad.contains(LOGIN_SECRET_ENV), "{bad}");
}

#[test]
fn incomplete_dev_flags_are_refused_with_the_variable_to_set() {
    let args: Vec<&str> = USER[..4]
        .iter()
        .chain(&["--dev-token", TOKEN])
        .copied()
        .collect();
    let no_email = parse(&args).unwrap().setup(addr(LOOPBACK), &local()).err();
    assert_eq!(
        no_email,
        Some(DevConfigError::MissingUser("LIBERTY_DEV_USER_EMAIL"))
    );
    let features = dev(&["--dev-project-features", "a"]).setup(addr(LOOPBACK), &local());
    assert_eq!(features.err(), Some(DevConfigError::FeaturesWithoutProject));
}

#[test]
fn the_dev_project_is_upserted_with_its_features() {
    let config = dev(&["--dev-project", "proj1", "--dev-project-features", "a,b"]);
    let project = config
        .setup(addr(LOOPBACK), &local())
        .unwrap()
        .project
        .unwrap();
    assert_eq!(
        (project.id.as_str(), project.features),
        ("proj1", vec!["a".to_owned(), "b".to_owned()])
    );
}

#[test]
fn the_dev_token_and_login_secret_are_never_printed() {
    let printed = format!("{:?}", token());
    assert!(!printed.contains(TOKEN), "{printed}");
    let printed = format!("{:?}", secret());
    assert!(!printed.contains(SECRET), "{printed}");
}
