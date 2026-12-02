//! Ctrl-C (SIGINT) scoped to one run of child process groups (a Studio e2e
//! session, a vitest run, `cargo xtask dev`). While a scope is alive, Ctrl-C
//! only sets a flag, so the run can stop its process groups, which
//! the terminal does not signal (they are not in the foreground group). Once
//! the scope is dropped, SIGINT behaves as by default again: the process ends.

use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

use anyhow::Context as _;
use signal_hook::consts::SIGINT;
use tokio::sync::watch;

/// How often a scope checks the Ctrl-C flag.
const POLL: Duration = Duration::from_millis(100);

/// The process-wide SIGINT state, installed once: `fired` records a Ctrl-C;
/// while `idle` is set (no scope alive), SIGINT runs its default action.
struct Handlers {
    fired: Arc<AtomicBool>,
    idle: Arc<AtomicBool>,
}

static HANDLERS: OnceLock<Handlers> = OnceLock::new();

fn handlers() -> anyhow::Result<&'static Handlers> {
    if let Some(handlers) = HANDLERS.get() {
        return Ok(handlers);
    }
    let fired = Arc::new(AtomicBool::new(false));
    let idle = Arc::new(AtomicBool::new(true));
    signal_hook::flag::register_conditional_default(SIGINT, Arc::clone(&idle))
        .context("installing the SIGINT handler")?;
    signal_hook::flag::register(SIGINT, Arc::clone(&fired))
        .context("installing the SIGINT handler")?;
    Ok(HANDLERS.get_or_init(|| Handlers { fired, idle }))
}

/// A live Ctrl-C scope. Dropping it restores the default SIGINT behaviour.
pub(crate) struct InterruptScope {
    poller: tokio::task::JoinHandle<()>,
}

impl Drop for InterruptScope {
    fn drop(&mut self) {
        self.poller.abort();
        if let Some(handlers) = HANDLERS.get() {
            handlers.idle.store(true, Ordering::SeqCst);
        }
    }
}

/// Opens a scope and returns it with a receiver that becomes `true` on
/// Ctrl-C. Open it before spawning anything, inside a Tokio runtime.
pub(crate) fn interrupt_scope() -> anyhow::Result<(InterruptScope, watch::Receiver<bool>)> {
    let handlers = handlers()?;
    handlers.fired.store(false, Ordering::SeqCst);
    handlers.idle.store(false, Ordering::SeqCst);
    let (tx, rx) = watch::channel(false);
    let fired = Arc::clone(&handlers.fired);
    let poller = tokio::spawn(async move {
        while !fired.load(Ordering::SeqCst) {
            tokio::time::sleep(POLL).await;
        }
        tx.send_replace(true);
    });
    Ok((InterruptScope { poller }, rx))
}

/// Waits until `interrupt` fires (forever when its sender is gone).
pub(crate) async fn interrupted(interrupt: &mut watch::Receiver<bool>) {
    if interrupt.wait_for(|fired| *fired).await.is_err() {
        std::future::pending::<()>().await;
    }
}
