//! `cargo xtask dev --console`: Vite and the real console listener on loopback.
//! A scratch database and random password isolate each run from Studio and
//! existing operator credentials. Only the server gets the database URL.
//! Human review: the local operator grant, file permissions and proxy boundary.

use std::io::Write as _;
use std::net::{Ipv4Addr, SocketAddr};
use std::process::Stdio;

use anyhow::{Context as _, ensure};
use camino::Utf8Path;
use liberty_auth::BuiltinRole;
use liberty_manage::OrganizationRole;
use liberty_store::DEFAULT_ORGANIZATION;

use super::certificate::{self, DevCertificate};
use super::children::{self, Child};
use super::command::{Mode, login_secret};
use super::database;
use crate::cleanup;
use crate::devenv::{DevEnv, Identity};
use crate::harness::{Database, DatabaseChoice};
use crate::{fs, process, testdb, workspace};

struct Ports {
    app: SocketAddr,
    api: SocketAddr,
}

impl Ports {
    fn new(env: &DevEnv) -> anyhow::Result<Self> {
        let config = &env.console;
        ensure!(
            config.port != 0 && config.api_port != 0 && config.port != config.api_port,
            "LIBERTY_CONSOLE_PORT and LIBERTY_CONSOLE_API_PORT must be distinct nonzero ports"
        );
        let local = |port| SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        Ok(Self {
            app: local(config.port),
            api: local(config.api_port),
        })
    }

    async fn check(&self) -> anyhow::Result<()> {
        for (addr, key) in [
            (self.app, "LIBERTY_CONSOLE_PORT"),
            (self.api, "LIBERTY_CONSOLE_API_PORT"),
        ] {
            ensure!(
                !process::listening(addr).await,
                "{addr} is in use. Set {key} to a free port"
            );
        }
        Ok(())
    }
}

/// Check both local listeners without starting the Console.
pub(super) async fn check_console_ports(env: &DevEnv) -> anyhow::Result<()> {
    Ports::new(env)?.check().await
}

pub(super) async fn run(
    root: &Utf8Path,
    env: &DevEnv,
    mode: Mode,
    demo: bool,
) -> anyhow::Result<()> {
    ensure!(
        std::env::var_os(testdb::EXTERNAL_URL_ENV).is_none(),
        "unset {} for the local Console demo",
        testdb::EXTERNAL_URL_ENV
    );
    let ports = Ports::new(env)?;
    ports.check().await?;
    let target = workspace::metadata(root)?.target_directory;
    let cert = certificate::issue(&target, env)?;
    let documents = demo.then(|| root.join("deploy/dev/seed/demo.ndjson"));
    if demo {
        crate::setup::demo_password(root)?;
    }
    let web = frontend(root, &cert, &ports, mode)?;
    let binary = database::build(root, &target, mode)?;
    let (_scope, mut interrupt) = process::interrupt_scope()?;
    let db = Database::create(root, DatabaseChoice::Scratch).await?;
    let session = Session {
        binary,
        db: &db,
        ports,
        identity: &env.identity,
        documents: documents.as_deref(),
    };
    let login = target.join(format!("console-login-{}", db.name));
    let outcome = match session.provision(&login) {
        Ok(()) => cleanup::finish(
            session.serve(web, &mut interrupt, &login).await,
            fs::remove_if_present(&login),
            "removing the login file",
        ),
        Err(error) => Err(error),
    };
    cleanup::finish(outcome, db.finish().await, "finishing the scratch database")
}

fn frontend(
    root: &Utf8Path,
    cert: &DevCertificate,
    ports: &Ports,
    mode: Mode,
) -> anyhow::Result<tokio::process::Command> {
    let dir = root.join("apps/console");
    process::run(
        process::tool("pnpm")
            .current_dir(&dir)
            .args(["install", "--frozen-lockfile"]),
    )
    .context("install the pnpm version pinned in apps/console/package.json")?;
    let command = match mode {
        Mode::Dev => "dev",
        Mode::Release => {
            process::run(process::tool("pnpm").current_dir(&dir).arg("build"))?;
            "preview"
        }
    };
    let mut web = process::child(dir.join("node_modules/.bin/vite"));
    web.arg(command)
        .args([
            "--host",
            &ports.app.ip().to_string(),
            "--port",
            &ports.app.port().to_string(),
            "--strictPort",
        ])
        .envs(cert.server_env())
        .env("LIBERTY_CONSOLE_API_PORT", ports.api.port().to_string())
        .current_dir(dir)
        .stdin(Stdio::null());
    Ok(web)
}

struct Session<'a> {
    binary: camino::Utf8PathBuf,
    db: &'a Database,
    ports: Ports,
    identity: &'a Identity,
    documents: Option<&'a Utf8Path>,
}

impl Session<'_> {
    fn command(&self, args: &[&str]) -> std::process::Command {
        let mut cmd = process::tool(&self.binary);
        cmd.args(args).env("LIBERTY_DATABASE_URL", &self.db.url);
        cmd
    }

    fn seed(&self) -> anyhow::Result<()> {
        let id = self.identity;
        let mut seed = self.command(&[
            "seed",
            "--project",
            &id.project,
            "--dataset",
            &id.dataset,
            "--acl-mode",
            "private",
        ]);
        if let Some(path) = self.documents {
            seed.arg("--documents").arg(path);
        }
        process::run(&mut seed)
    }

    fn provision(&self, login: &Utf8Path) -> anyhow::Result<()> {
        let id = self.identity;
        let password = login_secret(&self.binary)?;
        process::run(&mut self.command(&["migrate"]))?;
        self.seed()?;
        process::run_with_stdin(
            &mut self.command(&[
                "user",
                "create",
                "--id",
                &id.user_id,
                "--name",
                &id.user_name,
                "--email",
                &id.user_email,
            ]),
            &password,
        )?;
        process::run(&mut self.command(&[
            "member",
            "add",
            "--project",
            &id.project,
            "--user",
            &id.user_id,
            "--role",
            BuiltinRole::Administrator.name(),
        ]))?;
        // A project administrator in the project's organization opens every Console screen;
        // an editor met "Page unavailable" on webhooks, tokens, CORS and the organization.
        process::run(&mut self.command(&[
            "org",
            "add",
            "--organization",
            DEFAULT_ORGANIZATION.as_str(),
            "--user",
            &id.user_id,
            "--role",
            OrganizationRole::Administrator.name(),
        ]))?;
        process::run(&mut self.command(&["user", "grant-admin", "--user", &id.user_id]))?;
        let credentials = format!("{}\n{password}\n", id.user_email);
        ensure!(
            fs::create_private_file(login, credentials.as_bytes())?,
            "refusing to overwrite {login}"
        );
        Ok(())
    }

    async fn serve(
        &self,
        web: tokio::process::Command,
        interrupt: &mut tokio::sync::watch::Receiver<bool>,
        login: &Utf8Path,
    ) -> anyhow::Result<()> {
        let mut server = process::child(&self.binary);
        server
            .arg("console")
            .env("LIBERTY_DATABASE_URL", &self.db.url)
            .env("LIBERTY_CONSOLE_HTTP", self.ports.api.to_string())
            .env("LIBERTY_CONSOLE_HOST", self.ports.app.to_string())
            .stdin(Stdio::null());
        let api = Child::spawn("liberty console", vec![self.ports.api], server)?;
        let frontend = || Child::spawn("Console Vite", vec![self.ports.app], web);
        children::pair(api, frontend, interrupt, || {
            if self.documents.is_some() {
                writeln!(
                    std::io::stdout().lock(),
                    "Open Projects → {} → GROQ and run count(*[_type == \"post\"]).\nExpect 3 posts. More queries in deploy/dev/demo.md.",
                    self.identity.project
                )?;
            }
            writeln!(
                std::io::stdout().lock(),
                "\nConsole: https://{}/console/\nEmail and password: {}\nCtrl-C stops both servers and removes this temporary database.\n",
                self.ports.app, login
            ).context("printing Console details")
        }).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_cannot_select_another_target_or_drop_dev_data() {
        use crate::cli::Cli;
        use clap::Parser as _;

        assert!(Cli::try_parse_from(["xtask", "dev", "--demo"]).is_ok());
        for other in ["--console", "--fresh"] {
            let error = Cli::try_parse_from(["xtask", "dev", "--demo", other]).unwrap_err();
            assert_eq!(error.kind(), clap::error::ErrorKind::ArgumentConflict);
        }
    }

    #[test]
    fn override_both_ports_and_refuse_collisions() {
        let mut env = DevEnv::defined().unwrap();
        env.console.port = 1111;
        env.console.api_port = 2222;
        let ports = Ports::new(&env).unwrap();
        assert_eq!(ports.app, SocketAddr::from((Ipv4Addr::LOCALHOST, 1111)));
        assert_eq!(ports.api, SocketAddr::from((Ipv4Addr::LOCALHOST, 2222)));
        env.console.port = env.console.api_port;
        assert!(Ports::new(&env).is_err());
        env.console.port = 0;
        assert!(Ports::new(&env).is_err());
    }
}
