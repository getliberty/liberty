//! Paired API and frontend children of `cargo xtask dev`: each leads its own process group; both run until Ctrl-C or until
//! either exits, and are then stopped together (the group, then any
//! descendant left: `process::terminate_tree`).

use std::net::SocketAddr;
use std::time::Duration;

use anyhow::{Context as _, bail};
use process_wrap::tokio::ChildWrapper;
use tokio::process::Command;
use tokio::sync::watch;

use crate::process::{interrupted, listening, spawn_group, terminate_tree};

/// How long a child may take to listen (the Studio's first Vite build).
const START_TIMEOUT: Duration = Duration::from_secs(300);

/// Between checks for a child's exit.
const POLL: Duration = Duration::from_millis(250);

/// A running child and the addresses it may serve on (one is enough).
pub(super) struct Child {
    name: &'static str,
    addrs: Vec<SocketAddr>,
    process: Box<dyn ChildWrapper>,
}

impl Child {
    /// Starts `command` as `name`, which will listen on one of `addrs`.
    pub(super) fn spawn(
        name: &'static str,
        addrs: Vec<SocketAddr>,
        command: Command,
    ) -> anyhow::Result<Self> {
        let process = spawn_group(command).with_context(|| format!("starting {name}"))?;
        Ok(Self {
            name,
            addrs,
            process,
        })
    }

    /// Whether the child accepts connections on one of its addresses.
    async fn listening(&self) -> bool {
        for addr in &self.addrs {
            if listening(*addr).await {
                return true;
            }
        }
        false
    }

    /// An error when the child has exited.
    fn check_running(&mut self) -> anyhow::Result<()> {
        match self
            .process
            .try_wait()
            .with_context(|| format!("polling {}", self.name))?
        {
            Some(status) => bail!("{} exited ({status})", self.name),
            None => Ok(()),
        }
    }
}

/// Start the pair under one supervisor. A failed second spawn must also
/// stop the first child before the caller can release its database.
pub(super) async fn pair(
    api: Child,
    frontend: impl FnOnce() -> anyhow::Result<Child>,
    interrupt: &mut watch::Receiver<bool>,
    ready: impl FnOnce() -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let mut children = vec![api];
    let outcome = match frontend() {
        Ok(web) => {
            children.push(web);
            supervise(&mut children, interrupt, ready).await
        }
        Err(error) => Err(error),
    };
    crate::cleanup::finish(outcome, stop(&mut children).await, "cleanup")
}

/// Waits until every child listens; then `ready` runs. Returns when Ctrl-C
/// fires (`Ok`) or a child exits or does not start (`Err`).
async fn supervise(
    children: &mut [Child],
    interrupt: &mut watch::Receiver<bool>,
    ready: impl FnOnce() -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let deadline = tokio::time::Instant::now() + START_TIMEOUT;
    for index in 0..children.len() {
        while !children[index].listening().await {
            for child in children.iter_mut() {
                child.check_running()?;
            }
            let child = &children[index];
            if tokio::time::Instant::now() > deadline {
                bail!(
                    "{} did not listen on {:?} within {START_TIMEOUT:?}",
                    child.name,
                    child.addrs
                );
            }
            tokio::select! {
                () = tokio::time::sleep(POLL) => {}
                () = interrupted(interrupt) => return Ok(()),
            }
        }
    }
    ready()?;
    loop {
        for child in children.iter_mut() {
            child.check_running()?;
        }
        tokio::select! {
            () = tokio::time::sleep(POLL) => {}
            () = interrupted(interrupt) => return Ok(()),
        }
    }
}

/// Stops every child and its descendants; every child is stopped even when
/// stopping one fails, and every failure is in the error.
async fn stop(children: &mut [Child]) -> anyhow::Result<()> {
    let mut failures = Vec::new();
    for child in children.iter_mut() {
        if let Err(error) = terminate_tree(child.process.as_mut()).await {
            failures.push(format!(
                "stopping {} and its descendants: {error:#}",
                child.name
            ));
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        bail!("{}", failures.join("; "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sleeper() -> Command {
        let mut command = Command::new("sleep");
        command.arg("600");
        command
    }

    /// An address nothing listens on (a port bound and released).
    fn unused_addr() -> SocketAddr {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap()
    }

    #[tokio::test]
    async fn stop_ends_every_child() {
        let mut children = [
            Child::spawn("first", vec![unused_addr()], sleeper()).unwrap(),
            Child::spawn("second", vec![unused_addr()], sleeper()).unwrap(),
        ];
        for child in &mut children {
            assert!(child.check_running().is_ok());
        }
        stop(&mut children).await.unwrap();
        for child in &mut children {
            assert!(
                child.process.try_wait().unwrap().is_some(),
                "{} still runs",
                child.name
            );
        }
    }

    #[tokio::test]
    async fn a_child_that_exits_ends_the_session_with_its_name() {
        let mut exits = Command::new("true");
        exits.kill_on_drop(true);
        let mut children = [
            Child::spawn("sleeper", vec![unused_addr()], sleeper()).unwrap(),
            Child::spawn("quitter", vec![unused_addr()], exits).unwrap(),
        ];
        let (_tx, mut interrupt) = watch::channel(false);
        let error = supervise(&mut children, &mut interrupt, || Ok(()))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("quitter exited"), "{error:#}");
        stop(&mut children).await.unwrap();
    }

    #[tokio::test]
    async fn ctrl_c_ends_the_session_cleanly() {
        let mut children = [Child::spawn("sleeper", vec![unused_addr()], sleeper()).unwrap()];
        let (tx, mut interrupt) = watch::channel(false);
        tx.send_replace(true);
        assert!(
            supervise(&mut children, &mut interrupt, || Ok(()))
                .await
                .is_ok()
        );
        stop(&mut children).await.unwrap();
    }
}
