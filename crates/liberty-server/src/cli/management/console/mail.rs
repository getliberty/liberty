//! Bounded SMTP transport for transactional mail. The envelope contains
//! exactly the address bound to the code. Human review required for
//! credential handling, delivery failures and recipient privacy.

use std::fmt;
use std::sync::Arc;

use super::template::{InvalidTemplate, Notice};
use crate::metrics_reader::{HistoryReader, SystemMetricsReader, alerts};
use anyhow::{Context as _, anyhow, ensure};
use clap::Args;
use futures_util::future::BoxFuture;
use http::uri::Authority;
use lettre::address::Envelope;
use lettre::{Address, AsyncSmtpTransport, AsyncTransport as _, Tokio1Executor};
use liberty_core::ManagementLimits;
use liberty_manage::instance::AdminIssued;
use liberty_manage::invites::{Delivery, InvitationMailer, Issued};
use tokio::sync::Semaphore;
use tokio::time::timeout;
use url::Url;
use zeroize::Zeroizing;

const SMTP_URL: &str = "LIBERTY_SMTP_URL";
const SMTP_FROM: &str = "LIBERTY_SMTP_FROM";

#[derive(Args)]
pub(super) struct MailFlags {
    /// Sender address for project invitations. Set `LIBERTY_SMTP_URL` in
    /// the environment for implicit TLS or mandatory STARTTLS.
    #[arg(long, env = SMTP_FROM, hide_env_values = true)]
    smtp_from: Option<String>,
    /// Single operator address for opt-in backup and webhook incidents.
    #[arg(long, env = "LIBERTY_ALERT_TO", hide_env_values = true)]
    alert_to: Option<String>,
}

impl fmt::Debug for MailFlags {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MailFlags").finish_non_exhaustive()
    }
}

impl MailFlags {
    pub(super) fn configured(
        &self,
        host: &Authority,
        has_source: bool,
    ) -> anyhow::Result<Option<Arc<Mailer>>> {
        ensure!(
            self.alert_to.is_none() || has_source,
            "LIBERTY_ALERT_TO requires a backup report or metrics history"
        );
        let dsn = match std::env::var(SMTP_URL) {
            Ok(raw) => Zeroizing::new(raw),
            Err(std::env::VarError::NotPresent) => {
                ensure!(
                    self.smtp_from.is_none() && self.alert_to.is_none(),
                    "{SMTP_FROM} or LIBERTY_ALERT_TO requires {SMTP_URL}"
                );
                return Ok(None);
            }
            Err(std::env::VarError::NotUnicode(_)) => anyhow::bail!("{SMTP_URL} must be UTF-8"),
        };
        let from = self
            .smtp_from
            .as_deref()
            .ok_or_else(|| anyhow!("{SMTP_URL} requires {SMTP_FROM}"))?;
        let mut mailer = Mailer::new(host, &dsn, from)?;
        mailer.alert_to = self
            .alert_to
            .as_deref()
            .map(str::parse)
            .transpose()
            .context("LIBERTY_ALERT_TO requires a single email address")?;
        Ok(Some(Arc::new(mailer)))
    }
}

pub(super) struct Mailer {
    alert_to: Option<Address>,
    smtp: AsyncSmtpTransport<Tokio1Executor>,
    from: Address,
    link: String,
    slots: Semaphore,
}

impl Mailer {
    fn new(host: &Authority, dsn: &str, from: &str) -> anyhow::Result<Self> {
        // Restrict lettre's DSN grammar before handing it any credentials.
        // A missing password otherwise silently selects anonymous delivery.
        let url = Url::parse(dsn).with_context(|| format!("invalid {SMTP_URL}"))?;
        ensure!(
            matches!(
                (url.scheme(), url.query()),
                ("smtps", None) | ("smtp", Some("tls=required"))
            ) && matches!(url.path(), "" | "/")
                && url.fragment().is_none()
                && url.has_host()
                && url.port() != Some(0)
                && !dsn.chars().any(char::is_whitespace),
            "{SMTP_URL} requires smtps://host or smtp://host?tls=required"
        );
        ensure!(
            url.username().is_empty() == url.password().is_none(),
            "{SMTP_URL} requires both username and password when using authentication"
        );
        let smtp = AsyncSmtpTransport::<Tokio1Executor>::from_url(dsn)
            .map_err(|error| {
                anyhow!(
                    "invalid {SMTP_URL} or TLS configuration ({})",
                    relay_category(&error)
                )
            })?
            .timeout(Some(ManagementLimits::INVITATION_TIMEOUT))
            .build();
        let address = from
            .parse::<Address>()
            .with_context(|| format!("{SMTP_FROM} requires a single email address"))?;
        Ok(Self {
            smtp,
            alert_to: None,
            from: address,
            link: format!("https://{host}/console/"),
            slots: Semaphore::new(ManagementLimits::INVITATION_SENDS),
        })
    }

    fn message(
        &self,
        recipient: Address,
        notice: Notice<'_>,
    ) -> Result<(Envelope, Vec<u8>), Failure> {
        let bytes = notice
            .build(&self.link)?
            .from(AsRef::<str>::as_ref(&self.from))
            .to(AsRef::<str>::as_ref(&recipient))
            .write_to_vec()?;
        let envelope = Envelope::new(Some(self.from.clone()), vec![recipient])?;
        Ok((envelope, bytes))
    }

    async fn deliver(&self, to: &str, notice: Notice<'_>) -> Result<(), Failure> {
        let _slot = self.slots.try_acquire()?;
        let (envelope, message) = self.message(to.parse()?, notice)?;
        timeout(
            ManagementLimits::INVITATION_TIMEOUT,
            self.smtp.send_raw(&envelope, &message),
        )
        .await?
        .map_err(|error| Failure::Transport(relay_category(&error)))?;
        Ok(())
    }
}

/// A relay may echo an address, code or credentials in its response.
fn relay_category(error: &lettre::transport::smtp::Error) -> &'static str {
    if error.is_tls() {
        "TLS"
    } else if error.is_timeout() {
        "timeout"
    } else if error.is_transient() {
        "temporary refusal"
    } else if error.is_permanent() {
        "permanent refusal"
    } else {
        "transport"
    }
}

#[derive(Debug, thiserror::Error)]
enum Failure {
    #[error(transparent)]
    Template(#[from] InvalidTemplate),
    #[error("invalid recipient")]
    Recipient(#[from] lettre::address::AddressError),
    #[error("invalid envelope")]
    Envelope(#[from] lettre::error::Error),
    #[error("message encoding")]
    Message(#[from] std::io::Error),
    #[error("delivery capacity exhausted")]
    Busy(#[from] tokio::sync::TryAcquireError),
    #[error("delivery deadline")]
    Timeout(#[from] tokio::time::error::Elapsed),
    #[error("{0}")]
    Transport(&'static str),
}

impl Mailer {
    async fn handoff(&self, to: &str, notice: Notice<'_>) -> Delivery {
        match self.deliver(to, notice).await {
            Ok(()) => Delivery::Sent,
            Err(reason) => {
                tracing::warn!(%reason, "SMTP handoff failed");
                Delivery::Failed
            }
        }
    }
}

pub(super) async fn monitor(
    mailer: Option<&Mailer>,
    metrics: &SystemMetricsReader,
    history: Option<&HistoryReader>,
) -> ! {
    if let Some(mailer) = mailer
        && let Some(to) = &mailer.alert_to
    {
        alerts::monitor(metrics, history, async |alert| {
            mailer.handoff(to.as_ref(), Notice::Alert(alert)).await
        })
        .await;
    }
    std::future::pending().await
}

impl InvitationMailer for Mailer {
    fn send_admin<'a>(&'a self, invitation: &'a AdminIssued) -> BoxFuture<'a, Delivery> {
        Box::pin(self.handoff(&invitation.email, Notice::Administrator(invitation)))
    }

    fn send<'a>(&'a self, invitation: &'a Issued) -> BoxFuture<'a, Delivery> {
        Box::pin(self.handoff(&invitation.invitation.email, Notice::Invitation(invitation)))
    }
}

#[cfg(test)]
mod tests {
    use liberty_manage::invites::{AcceptCode, Invitation, InviteStatus};
    use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
    use tokio::net::TcpListener;

    use super::*;

    fn mailer(dsn: &str) -> anyhow::Result<Mailer> {
        Mailer::new(
            &"lake.example.org:8443".parse().unwrap(),
            dsn,
            "team@example.org",
        )
    }

    fn invite() -> Issued {
        Issued {
            invitation: Invitation {
                id: "invite1".parse().unwrap(),
                project: "project1".parse().unwrap(),
                email: "member@example.org".into(),
                role_name: "viewer".into(),
                status: InviteStatus::Pending,
                created_at: "2026-12-20T10:00:00Z".into(),
                expires_at: "2026-12-27T10:00:00Z".into(),
            },
            delivery: None,
            code: AcceptCode::new("test-code"),
        }
    }

    #[test]
    fn rejects_plaintext_and_ambiguous_urls_without_echoing_credentials() {
        for dsn in [
            "smtp://user:secret@host",
            "smtp://user:secret@host?tls=opportunistic",
            "smtp://user:secret@host?tls=required&tls=opportunistic",
            "smtps://secret@host",
            "smtps://user:secret@host/path",
            "smtps://user:secret@host#ignored",
            "smtps://user:secret@host:invalid",
        ] {
            let Err(error) = mailer(dsn) else {
                panic!("unsafe configuration accepted")
            };
            assert!(!format!("{error:#}").contains("secret"));
        }
    }

    #[test]
    fn invitation_has_one_recipient_and_a_secret_free_link() {
        let mailer = mailer("smtps://relay.example.org").unwrap();
        let issued = invite();
        let (envelope, message) = mailer
            .message(
                issued.invitation.email.parse().unwrap(),
                Notice::Invitation(&issued),
            )
            .unwrap();
        let recipients = envelope.to();
        assert_eq!(recipients.len(), 1);
        assert_eq!(recipients[0].to_string(), issued.invitation.email);
        let wire = String::from_utf8(message).unwrap();
        assert!(wire.contains("project1"));
        assert!(wire.contains(&issued.invitation.expires_at));
        assert!(wire.contains("\r\nhttps://lake.example.org:8443/console/?invite=1\r\n"));
        assert!(wire.contains("\r\ntest-code\r\n"));
        let plain = wire.split_once("Content-Type: text/html").unwrap().0;
        assert_eq!(plain.matches("test-code").count(), 1);
        assert!(wire.contains("multipart/alternative"));
        assert!(wire.contains("Content-ID: <mark@liberty>"));
    }

    #[test]
    fn administrator_invitation_uses_the_dedicated_layout_and_bound_recipient() {
        let issued = AdminIssued {
            email: "operator@example.org".into(),
            expires_at: "2026-12-27T10:00:00Z".into(),
            code: AcceptCode::new(format!("admin-{}", "a".repeat(64))),
            delivery: None,
        };
        let mailer = mailer("smtps://relay.example.org").unwrap();
        let (envelope, message) = mailer
            .message(
                issued.email.parse().unwrap(),
                Notice::Administrator(&issued),
            )
            .unwrap();
        assert_eq!(envelope.to(), &[issued.email.parse::<Address>().unwrap()]);
        let wire = String::from_utf8(message).unwrap();
        assert!(wire.contains("Liberty instance administrator invitation"));
        assert!(wire.contains("multipart/alternative"));
    }

    #[tokio::test]
    async fn relay_without_starttls_never_receives_auth_or_message() {
        let relay = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let local = relay.local_addr().unwrap();
        let mailer = mailer(&format!("smtp://user:secret@{local}?tls=required")).unwrap();
        let server = async {
            let (socket, _) = relay.accept().await.unwrap();
            let mut socket = BufReader::new(socket);
            socket.write_all(b"220 localhost\r\n").await.unwrap();
            let mut line = String::new();
            socket.read_line(&mut line).await.unwrap();
            assert!(line.starts_with("EHLO "));
            socket
                .write_all(b"250-localhost\r\n250 AUTH PLAIN\r\n")
                .await
                .unwrap();
            line.clear();
            socket.read_line(&mut line).await.unwrap();
            assert!(line.is_empty() || line == "QUIT\r\n");
        };
        let issued = invite();
        let ((), outcome) = tokio::join!(server, mailer.send(&issued));
        assert!(matches!(outcome, Delivery::Failed));
    }
}
