//! The per-listener cost of one `mutation` event (BUG-TWO-TABS fan-out
//! measurement, audit `api/listen-sse-copies`). A listener event's data is
//! encoded once per (transaction, document) as shared `Bytes` chunks
//! (`liberty_listen::Frame::data`); compare per listener:
//!
//! - `copy`: the previous `mutation` framer:
//!   `concat` the chunks, check UTF-8, build an axum `Event` (whose `data`
//!   scans for line breaks and copies the text again). O(event bytes).
//! - `chunk_refs`: hand the same chunks on as new handles (a reference-count
//!   bump each), the lower bound. O(chunks).
//! - `shared`: the production framer including the SSE prefix and terminator.
//!   O(id length + chunks). None of these measure network delivery.
//!
//! Sizes: a small edit (2.4 KB), a typical document with bodies (17 KB),
//! a large one (131 KB), 1 MB. Run:
//! `cargo bench -p liberty-api --features testing --bench listen_fanout`.

use std::hint::black_box;

use axum::body::{Bytes, to_bytes};
use axum::response::sse::Event;
use axum::response::{IntoResponse, Sse};
use criterion::{BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};

/// An event's chunks as the encoder shares them: header, mutations,
/// effects, previous, result and tail, together `size` bytes of one-line
/// JSON-like text.
fn chunks(size: usize) -> Vec<Bytes> {
    let text = |len: usize| {
        let unit = br#"{"_key":"k1","_type":"block","text":"lorem ipsum"},"#;
        Bytes::from(unit.iter().copied().cycle().take(len).collect::<Vec<u8>>())
    };
    let (header, tail) = (192, 100);
    let body = size.saturating_sub(header + tail);
    vec![
        text(header),
        text(body / 8),
        text(body / 8),
        text(body * 3 / 8),
        text(body - body / 8 * 2 - body * 3 / 8),
        text(tail),
    ]
}

/// Original `mutation`: one copy into a `String`, one into the event.
fn copy(chunks: &[Bytes]) -> Event {
    let data: Vec<u8> = chunks.concat();
    let data = String::from_utf8(data).unwrap_or_else(|error| panic!("{error}"));
    Event::default().event("mutation").id("txn#doc").data(data)
}

/// The shared chunks, handed on.
fn chunk_refs(chunks: &[Bytes]) -> Vec<Bytes> {
    chunks.to_vec()
}

fn shared(event: &[Bytes]) -> Vec<Bytes> {
    liberty_api::frame_mutation("mutation", "txn#doc", event).expect("valid event")
}

fn assert_parity(event: &[Bytes]) {
    let events = futures_util::stream::iter([Ok::<_, std::convert::Infallible>(copy(event))]);
    let body = Sse::new(events).into_response().into_body();
    let reference = futures_util::FutureExt::now_or_never(to_bytes(body, usize::MAX))
        .expect("one synchronous event")
        .expect("infallible body");
    assert_eq!(shared(event).concat(), reference);
}

fn fanout(c: &mut Criterion) {
    let mut group = c.benchmark_group("listen_fanout");
    for (label, size) in [
        ("2.4KB", 2_400),
        ("17KB", 17_000),
        ("131KB", 131_000),
        ("1MB", 1 << 20),
    ] {
        let event = chunks(size);
        assert_parity(&event);
        group.throughput(Throughput::Bytes(size as u64));
        group.bench_with_input(BenchmarkId::new("shared", label), &event, |b, event| {
            b.iter(|| black_box(shared(black_box(event))));
        });
        group.bench_with_input(BenchmarkId::new("copy", label), &event, |b, event| {
            b.iter(|| black_box(copy(black_box(event))));
        });
        group.bench_with_input(BenchmarkId::new("chunk_refs", label), &event, |b, event| {
            b.iter(|| black_box(chunk_refs(black_box(event))));
        });
    }
    group.finish();
}

criterion_group!(benches, fanout);
criterion_main!(benches);
