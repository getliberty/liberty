//! Operator account creation and explicit linking of verified external identities.
//! `liberty user create --email <email> --name <name> [--id <user_id>]`:
//! creates a user account in `public.users`. Reads the password from an
//! interactive terminal prompt or stdin — never a CLI flag (`ps` exposes
//! argv) — hashes it with Argon2id (`AuthLimits::DEFAULT`), and prints the
//! created user's id to stdout. Passwords and hashes are never logged.
//! Human review: auth.
//! - `admin`: audited local changes to human accounts.

mod admin;

use std::io::{BufRead as _, IsTerminal as _, Write as _};

use anyhow::{Context as _, bail};
use clap::{Args, Subcommand};
use liberty_auth::{Password, hash_password};
use liberty_core::{EmailAddress, Limits, UserId};
use liberty_store::{ExternalIdentity, NewUser, Store, StoredUser};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::database::DatabaseConfig;

/// `liberty user …`.
#[derive(Debug, Subcommand)]
pub(crate) enum UserCommand {
    /// Create a user account (reads password from TTY prompt or stdin).
    Create(Box<CreateUserConfig>),
    /// Grant instance administration to an existing active user.
    GrantAdmin(Box<admin::Account>),
    /// Revoke instance administration only. Confirm with the same user id.
    RevokeAdmin(Box<admin::Revoke>),
    /// Revoke all local sessions for one account. Print the count revoked.
    #[command(long_about = admin::sessions_help())]
    RevokeSessions(Box<admin::Revoke>),
    /// Link a verified external identity to an existing active user.
    LinkIdentity(Box<IdentityConfig>),
    /// Remove an exact link. Existing sessions are separate.
    UnlinkIdentity(Box<IdentityConfig>),
}

/// Operator-confirmed identity. Both commands require the exact user and pair.
#[derive(Debug, Args)]
pub(crate) struct IdentityConfig {
    /// Existing local account id.
    #[arg(long)]
    user: UserId,
    /// Exact canonical HTTPS issuer URL (iss).
    #[arg(long)]
    issuer: String,
    /// Case-sensitive provider subject (sub). Never pass a token.
    #[arg(long)]
    subject: String,
    #[command(flatten)]
    database: DatabaseConfig,
}

/// Flags of `liberty user create` (intentionally no `--password` flag).
#[derive(Debug, Clone, Args)]
pub(crate) struct CreateUserConfig {
    /// Unique e-mail address (case-insensitively unique).
    #[arg(long)]
    pub(crate) email: String,
    /// Display name.
    #[arg(long)]
    pub(crate) name: String,
    /// Optional stable user id (defaults to a generated `u-<uuidv7>` id).
    #[arg(long)]
    pub(crate) id: Option<UserId>,
    /// The database.
    #[command(flatten)]
    pub(crate) database: DatabaseConfig,
}

/// Runs `liberty user …`.
pub(crate) async fn run(command: UserCommand) -> anyhow::Result<()> {
    let (change, config) = match command {
        UserCommand::Create(config) => return create(*config).await,
        UserCommand::GrantAdmin(config) => return admin::grant(*config).await,
        UserCommand::RevokeAdmin(config) => return admin::revoke(*config).await,
        UserCommand::RevokeSessions(config) => return admin::revoke_sessions(*config).await,
        UserCommand::LinkIdentity(config) => (IdentityChange::Link, config),
        UserCommand::UnlinkIdentity(config) => (IdentityChange::Unlink, config),
    };
    let identity = ExternalIdentity::new(&config.issuer, &config.subject)?;
    let store = config.database.connect().await?;
    let users = store.access().users();
    match change {
        IdentityChange::Link => users.link_identity(&config.user, &identity).await,
        IdentityChange::Unlink => users.unlink_identity(&config.user, &identity).await,
    }
    .with_context(|| format!("cannot update identity link for user {}", config.user))
}

enum IdentityChange {
    Link,
    Unlink,
}

async fn create(config: CreateUserConfig) -> anyhow::Result<()> {
    let account = Account {
        id: config.id,
        email: config.email.trim(),
        name: config.name.trim(),
    };
    account.check()?;
    let password = read_password_from_stdin()?;
    let store = config.database.connect().await?;
    let stored = create_account(&store, account, password).await?;
    writeln!(std::io::stdout().lock(), "{}", stored.id).context("printing the user id")
}

/// A local account to create, trimmed.
pub(crate) struct Account<'a> {
    /// Generated when absent.
    pub(crate) id: Option<UserId>,
    pub(crate) email: &'a str,
    pub(crate) name: &'a str,
}

impl Account<'_> {
    fn check(&self) -> anyhow::Result<()> {
        EmailAddress::check(self.email).context("invalid e-mail address")?;
        if self.name.is_empty() {
            bail!("the name must not be empty");
        }
        Ok(())
    }
}

/// Hashes `password` and stores `account`.
pub(crate) async fn create_account(
    store: &Store,
    account: Account<'_>,
    password: Password,
) -> anyhow::Result<StoredUser> {
    account.check()?;
    let Account { id, email, name } = account;
    let id = match id {
        Some(id) => id,
        None => generate_user_id()?,
    };
    let hash = tokio::task::spawn_blocking(move || hash_password(&password, &Limits::DEFAULT.auth))
        .await
        .context("password hashing task failed")?
        .context("cannot hash password")?;
    let stored = store
        .access()
        .users()
        .create(NewUser {
            id: &id,
            email,
            name,
            password_hash: Some(hash.as_str()),
        })
        .await
        .with_context(|| format!("cannot create user {email:?}"))?;
    tracing::info!(user_id = %stored.id, email = %stored.email, "user created");
    Ok(stored)
}

fn generate_user_id() -> anyhow::Result<UserId> {
    let raw = format!("u-{}", Uuid::now_v7().simple());
    raw.parse()
        .with_context(|| format!("generated user id {raw:?} is invalid"))
}

/// Reads a single password line from stdin. When stdin is an interactive
/// terminal, prompts on stderr and disables terminal echo via `rustix::termios`
/// (restored automatically by an RAII guard on return or unwind). Strips only
/// a single trailing newline (`\n` or `\r\n`) so leading/trailing spaces in a
/// password are preserved.
fn read_password_from_stdin() -> anyhow::Result<Password> {
    let stdin = std::io::stdin();
    let is_tty = stdin.is_terminal();
    let echo_guard = if is_tty {
        let mut stderr = std::io::stderr().lock();
        write!(stderr, "Password: ").context("writing password prompt")?;
        stderr.flush().context("flushing password prompt")?;
        Some(EchoGuard::disable(&stdin)?)
    } else {
        None
    };
    let mut buf = Zeroizing::new(String::new());
    let read_result = stdin
        .lock()
        .read_line(&mut buf)
        .context("reading password from stdin");
    drop(echo_guard);
    if is_tty {
        let mut stderr = std::io::stderr().lock();
        writeln!(stderr).context("writing newline after password prompt")?;
    }
    read_result?;
    if buf.ends_with('\n') {
        buf.pop();
        if buf.ends_with('\r') {
            buf.pop();
        }
    }
    Password::new(buf.as_str())
        .context("password must not be empty (provide the password on stdin or at the prompt)")
}

/// Restores terminal `ECHO` on drop (even on early return or panic).
#[cfg(unix)]
struct EchoGuard<'a> {
    stdin: &'a std::io::Stdin,
    original: rustix::termios::Termios,
}

#[cfg(unix)]
impl<'a> EchoGuard<'a> {
    fn disable(stdin: &'a std::io::Stdin) -> anyhow::Result<Self> {
        use rustix::termios::{LocalModes, OptionalActions, tcgetattr, tcsetattr};

        let original = tcgetattr(stdin).context("reading terminal attributes")?;
        let mut no_echo = original.clone();
        no_echo.local_modes.remove(LocalModes::ECHO);
        tcsetattr(stdin, OptionalActions::Now, &no_echo).context("disabling terminal echo")?;
        Ok(Self { stdin, original })
    }
}

#[cfg(unix)]
impl Drop for EchoGuard<'_> {
    fn drop(&mut self) {
        if let Err(error) = rustix::termios::tcsetattr(
            self.stdin,
            rustix::termios::OptionalActions::Now,
            &self.original,
        ) {
            tracing::warn!(%error, "cannot restore terminal echo");
        }
    }
}

#[cfg(not(unix))]
struct EchoGuard;

#[cfg(not(unix))]
impl EchoGuard {
    fn disable(_stdin: &std::io::Stdin) -> anyhow::Result<Self> {
        Ok(Self)
    }
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use super::*;

    #[derive(Debug, Parser)]
    struct TestCli {
        #[command(subcommand)]
        command: UserCommand,
    }

    #[test]
    fn identity_changes_require_the_user_and_exact_pair() {
        for command in ["link-identity", "unlink-identity"] {
            let args = [
                "liberty",
                command,
                "--database-url",
                "postgres://127.0.0.1/unused",
                "--user",
                "author",
                "--issuer",
                "https://id.example",
                "--subject",
                "subject",
            ];
            TestCli::try_parse_from(args).unwrap();
            for offset in [4, 6, 8] {
                let mut missing = args.to_vec();
                missing.drain(offset..offset + 2);
                assert!(TestCli::try_parse_from(missing).is_err());
            }
        }
    }

    #[test]
    fn user_create_rejects_password_flag() {
        let parsed = TestCli::try_parse_from([
            "liberty",
            "create",
            "--email",
            "alice@example.test",
            "--name",
            "Alice",
            "--password",
            "secret",
            "--database-url",
            "postgres://unused@127.0.0.1:1/x",
        ]);
        assert!(parsed.is_err(), "CLI must never accept a --password flag");
    }

    #[test]
    fn generated_user_id_is_valid() {
        let id = generate_user_id().unwrap();
        assert!(id.as_str().starts_with("u-"));
    }
}
