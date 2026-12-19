//! Subcommand → scenario. With `--certify` every subcommand starts with
//! the preflight (conditions recorded, quiet machine and fit storage
//! required) and ends with the storage measured again (no drift allowed).

use anyhow::{Result, bail};

use super::env::Ctx;
use super::{failover, faults, history, notify, pipeline, protocol, reads, wal_cost};
use crate::claims::claims;
use crate::cli::Bench;
use crate::report::out;
use crate::server::{BenchServer, preflight, storage_after};

/// Runs `bench`.
pub(crate) async fn run(ctx: &Ctx, def: &BenchServer, bench: &Bench) -> Result<()> {
    let start = if ctx.args.certify || matches!(bench, Bench::Preflight) {
        preflight(
            def,
            ctx.platform.as_ref(),
            &ctx.database_url,
            ctx.raw_dir.as_deref(),
            ctx.args.certify,
        )
        .await?
    } else {
        None
    };
    let result = scenario(ctx, bench).await;
    let (Some(start), Some(platform), true) = (start, &ctx.platform, ctx.args.certify) else {
        return result;
    };
    let storage = storage_after(def, platform, &start, ctx.raw_dir.as_deref()).await;
    match (result, storage) {
        (Ok(()), storage) => storage,
        (Err(error), Ok(())) => Err(error),
        (Err(error), Err(drift)) => Err(error.context(format!("and {drift:#}"))),
    }
}

async fn scenario(ctx: &Ctx, bench: &Bench) -> Result<()> {
    match bench {
        Bench::All => protocol::decide::all(ctx).await,
        Bench::B1 { rates } => pipeline::b1(ctx, rates).await.map(|_| ()),
        Bench::B2 => pipeline::b2(ctx).await,
        Bench::B5 => faults::b5(ctx).await,
        Bench::B6 => notify::b6(ctx).await,
        Bench::B7 => wal_cost::b7(ctx).await,
        Bench::B8 { rates } => pipeline::b8(ctx, rates).await.map(|_| ()),
        Bench::B10 { snapshot_secs } => pipeline::b10(ctx, *snapshot_secs).await.map(|_| ()),
        Bench::B11 => pipeline::b11(ctx).await.map(|_| ()),
        Bench::B12 => failover::b12(ctx).await,
        Bench::B13 => history::b13(ctx).await,
        Bench::Reads => reads::reads(ctx).await,
        Bench::Claims => claims(ctx).await,
        Bench::Gate {
            gate,
            path,
            capacity,
        } => pipeline::gate(ctx, *gate, *path, *capacity)
            .await
            .map(|_| ()),
        Bench::Preflight => {
            out("preflight done");
            Ok(())
        }
        Bench::Server { .. } => bail!("`server` is handled before a database is chosen"),
    }
}
