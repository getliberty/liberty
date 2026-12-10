//! Offline inventory over an in-memory export. Measure the complete reader,
//! queue, document transforms, asset hashes and integrity checks. Fixture
//! generation and file-system cache variance stay outside the timed region.

use std::alloc::System;
use std::hash::{DefaultHasher, Hasher as _};
use std::io::{Cursor, Write as _};
use std::sync::Arc;
use std::time::Duration;

use criterion::{Criterion, Throughput};
use flate2::Compression;
use flate2::write::GzEncoder;
use liberty_assets::ContentHasher;
use liberty_core::ImportLimits;
use liberty_import::{ArchiveCheck, ArchiveReader, check_archive};
use liberty_wire::hosts::SANITY_CDN_SUFFIXES;
use serde_json::json;
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};
use tar::{Builder, Header};
use tokio::runtime::Runtime;

#[global_allocator]
static ALLOCATOR: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

const POSTS: usize = 1024;

fn append(tar: &mut Builder<Vec<u8>>, name: &str, data: &[u8]) {
    let mut header = Header::new_gnu();
    header.set_mode(0o644);
    header.set_size(data.len() as u64);
    header.set_cksum();
    tar.append_data(&mut header, name, data).unwrap();
}

// Distinct, low-compressibility bytes stand in for already compressed media.
// Preflight checks export names and bytes independently of file formats.
fn asset(index: usize, bytes: usize) -> (String, Vec<u8>) {
    let mut body = vec![0; bytes];
    for (offset, chunk) in body.as_chunks_mut::<8>().0.iter_mut().enumerate() {
        let mut hash = DefaultHasher::new();
        hash.write_usize(index);
        hash.write_usize(offset);
        chunk.copy_from_slice(&hash.finish().to_le_bytes());
    }
    let mut hasher = ContentHasher::new(bytes as u64);
    hasher.update(&body).unwrap();
    (format!("files/{}.bin", hasher.finish().sha1), body)
}

fn export(files: usize, bytes: usize) -> Vec<u8> {
    let assets: Vec<_> = (0..files).map(|i| asset(i, bytes)).collect();
    let mut docs = Vec::new();
    for index in 0..POSTS {
        let mut post = json!({
            "_id":format!("post-{index}"),"_type":"post","title":format!("Story {index}"),
            "body":[{"_type":"block","children":[{"_type":"span","text":"Local news. ".repeat(48)}]}],
            "author":{"_type":"reference","_ref":"author"}
        });
        if !assets.is_empty() {
            let path = &assets[index % files].0;
            post["attachment"] = json!({"_sanityAsset":format!("file@file://./{path}")});
        }
        serde_json::to_writer(&mut docs, &post).unwrap();
        docs.push(b'\n');
    }
    let mut tar = Builder::new(Vec::new());
    append(&mut tar, "data.ndjson", &docs);
    for (name, body) in assets {
        append(&mut tar, &name, &body);
    }
    tar.into_inner().unwrap()
}

fn measure(
    c: &mut Criterion,
    rt: &Runtime,
    name: &str,
    tar: Vec<u8>,
    files: usize,
) -> std::io::Result<()> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(&tar).unwrap();
    let mut group = c.benchmark_group(name);
    group.throughput(Throughput::Bytes(tar.len() as u64));
    for (kind, data) in [("tar", tar), ("gzip", encoder.finish().unwrap())] {
        let data = Arc::<[u8]>::from(data);
        let run = || {
            let reader =
                ArchiveReader::from_reader(Cursor::new(Arc::clone(&data)), ImportLimits::DEFAULT);
            rt.block_on(check_archive(reader, SANITY_CDN_SUFFIXES))
                .unwrap()
        };
        assert_eq!(
            run(),
            ArchiveCheck {
                documents: POSTS as u64,
                asset_files: files as u64,
                ..ArchiveCheck::default()
            }
        );
        let region = Region::new(ALLOCATOR);
        drop(run());
        let stats = region.change();
        writeln!(
            std::io::stdout(),
            "alloc {name}/{kind} {} allocations, {} bytes allocated",
            stats.allocations,
            stats.bytes_allocated
        )?;
        group.bench_function(kind, |b| b.iter(run));
    }
    group.finish();
    Ok(())
}

fn main() -> std::io::Result<()> {
    let mut criterion = Criterion::default()
        .sample_size(15)
        .warm_up_time(Duration::from_secs(1))
        .measurement_time(Duration::from_secs(3))
        .configure_from_args();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    for (name, files, bytes) in [
        ("documents", 0, 0),
        ("icons", POSTS, 4096),
        ("media", 16, 1 << 20),
    ] {
        measure(&mut criterion, &runtime, name, export(files, bytes), files)?;
    }
    criterion.final_summary();
    Ok(())
}
