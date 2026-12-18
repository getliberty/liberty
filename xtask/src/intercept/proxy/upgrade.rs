//! Protocol upgrades (WebSocket): once both sides switched protocols, the
//! proxy pipes raw bytes between them.

use std::sync::Arc;

use hyper::upgrade::OnUpgrade;
use hyper_util::rt::TokioIo;

use super::access_log::AccessLog;

/// Splices the client and upstream connections together once both upgrades
/// complete, in the background.
pub(super) fn tunnel(client: OnUpgrade, upstream: OnUpgrade, access_log: Arc<AccessLog>) {
    tokio::spawn(async move {
        if let Err(error) = splice(client, upstream).await {
            access_log.log(format_args!("upgraded connection failed: {error:#}"));
        }
    });
}

async fn splice(client: OnUpgrade, upstream: OnUpgrade) -> anyhow::Result<()> {
    let (client, upstream) = tokio::try_join!(client, upstream)?;
    tokio::io::copy_bidirectional(&mut TokioIo::new(client), &mut TokioIo::new(upstream)).await?;
    Ok(())
}
