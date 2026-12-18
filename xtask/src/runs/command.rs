//! `cargo xtask runs [stop [--pid <pid>]]`.

use std::io::Write as _;

use anyhow::Context as _;

use super::stop;
use crate::lock::{self, Holder};
use crate::{verify, workspace};

/// Arguments of `cargo xtask runs`.
#[derive(Debug, clap::Args)]
pub struct Args {
    #[command(subcommand)]
    action: Option<Action>,
}

#[derive(Debug, clap::Subcommand)]
enum Action {
    /// Interrupt this checkout's verify or ready run and the children it
    /// started (SIGINT to its process group, as Ctrl-C would).
    Stop {
        /// The run's pid, as `runs` lists it; refused unless it is this
        /// checkout's run.
        #[arg(long)]
        pid: Option<u32>,
    },
}

pub fn run(Args { action }: Args) -> anyhow::Result<()> {
    let root = workspace::root()?;
    let own = lock::run_lock(&root)?.holder()?;
    let slots = verify::slot_holders(&root)?;
    match action {
        None => list(
            own.as_ref(),
            &slots,
            crate::suites::studio_e2e_lock(&root)?.holder()?.as_ref(),
        ),
        Some(Action::Stop { pid }) => {
            let caller = group_of_this_process();
            let target = stop::target(&root, own.as_ref(), pid, &slots, caller)?;
            let group = rustix::process::Pid::from_raw(i32::try_from(target.group)?)
                .with_context(|| format!("process group {} is not a valid pid", target.group))?;
            rustix::process::kill_process_group(group, rustix::process::Signal::INT)
                .with_context(|| format!("interrupting process group {}", target.group))?;
            writeln!(
                std::io::stdout().lock(),
                "interrupted process group {} (this checkout's run)",
                target.group
            )
            .context("writing to stdout")
        }
    }
}

fn group_of_this_process() -> u32 {
    rustix::process::getpgrp()
        .as_raw_nonzero()
        .get()
        .unsigned_abs()
}

fn list(own: Option<&Holder>, slots: &[Holder], studio_e2e: Option<&Holder>) -> anyhow::Result<()> {
    let mut out = std::io::stdout().lock();
    match own {
        Some(holder) => writeln!(out, "this checkout: {holder}")?,
        None => writeln!(out, "this checkout: no run")?,
    }
    writeln!(out, "verify slots held: {}", slots.len())?;
    for holder in slots {
        writeln!(out, "  {holder}")?;
    }
    match studio_e2e {
        Some(holder) => writeln!(out, "studio-e2e lock: {holder}")?,
        None => writeln!(out, "studio-e2e lock: free")?,
    }
    Ok(())
}
