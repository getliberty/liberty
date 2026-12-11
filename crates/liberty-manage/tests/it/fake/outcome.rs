//! A command's applied output in a test: the one home of `applied`.

use liberty_manage::{CallContext, Confirm, Handler, Mode, Outcome, Result, Service};

/// Runs `command` as `ctx` and answers its output, or why it did not run.
pub(crate) async fn applied<C: Handler>(
    service: &Service,
    ctx: &CallContext,
    command: C,
    confirm: Option<&Confirm>,
) -> Result<C::Output> {
    match service.run(ctx, command, Mode::Apply, confirm).await? {
        Outcome::Applied(output) => Ok(output),
        Outcome::WouldApply(event) => panic!("applied, not planned: {event:?}"),
    }
}
