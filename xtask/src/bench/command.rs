//! The `bench` command: arguments and dispatch.
//!
//! Owner: M4 Task A7. A0 created it as a stub that refuses to run (an error,
//! never a skip).

/// Arguments of `cargo xtask bench`.
#[derive(Debug, clap::Args)]
pub struct Args {}

/// Refuses until M4 Task A7 builds the drivers.
pub fn run(_args: Args) -> anyhow::Result<()> {
    anyhow::bail!(
        "not built yet: `cargo xtask bench` lands with M4 Task A7 \
         (docs/performance.md)"
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn bench_refuses_and_names_its_task() {
        let message = super::run(super::Args {}).unwrap_err().to_string();
        assert!(
            message.contains("not built yet") && message.contains("A7"),
            "{message}"
        );
    }
}
