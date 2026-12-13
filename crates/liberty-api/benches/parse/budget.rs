//! Request text's parse expansion, measured: the peak heap parsing the
//! worst shapes of request text makes, per byte of text, stays within
//! `HttpLimits::PARSED_BYTES_PER_TEXT_BYTE`, what `admission::body_memory`
//! charges each byte (audit row `server/body-memory-fixed-default`). A test
//! binary of its own (`[[test]] parse_budget`, beside the benches as the
//! budget tests of `liberty-mutate` and `liberty-value`), so no other
//! test shares the allocator.
//!
//! The targets are what the API parses request bodies into: `POST
//! /data/query` parameters as `serde_json::Value` (`preserve_order`: an
//! 80-byte value, objects as `IndexMap`), management bodies the same, and
//! mutate and actions bodies as `liberty_value::Value`.
//!
//! The meter is `dhat`'s exact high-water mark (as `liberty-image`'s
//! decode gates). It counts a `realloc` as a resize, but the server's
//! allocator copies a grown block, so the old and the new block exist at
//! once: the test adds the largest old block one growth can leave, the
//! slots of the largest container (a `Vec` grown by doubling holds less
//! than that before its last growth), and the text itself (the charge
//! counts its own byte).
//!
//! Print the table: `cargo nextest run -p liberty-api --test parse_budget
//! --no-capture`.

use std::fmt::Write as _;
use std::mem::size_of;

use liberty_core::HttpLimits;
use liberty_value::MAX_DEPTH;
use liberty_wire::{MutateRequest, QueryRequest};

#[global_allocator]
static ALLOC: dhat::Alloc = dhat::Alloc;

/// About this much text per shape: large next to the fixed costs, and the
/// element counts are one past a power of two, where a doubling `Vec` has
/// the most unused room.
const TEXT_BYTES: usize = 1 << 20;

/// A shape of request text: `count` copies of `element` in one container
/// (an array, or with `keyed` an object whose keys are distinct).
struct Shape {
    name: &'static str,
    element: String,
    keyed: bool,
}

impl Shape {
    fn new(name: &'static str, element: impl Into<String>) -> Self {
        Self {
            name,
            element: element.into(),
            keyed: false,
        }
    }

    /// The most elements one past a power of two that fit the text size.
    fn count(&self) -> usize {
        let per = self.element.len() + 1;
        (TEXT_BYTES / per).next_power_of_two() / 2 + 1
    }

    /// The container's JSON text.
    fn container(&self) -> String {
        let count = self.count();
        let mut text = String::with_capacity(count * (self.element.len() + 8) + 2);
        text.push(if self.keyed { '{' } else { '[' });
        for i in 0..count {
            if i > 0 {
                text.push(',');
            }
            if self.keyed {
                write!(text, "\"{i:x}\":").expect("writing to a String cannot fail");
            }
            text.push_str(&self.element);
        }
        text.push(if self.keyed { '}' } else { ']' });
        text
    }
}

/// The worst shapes: values as small as JSON writes them, each one a slot
/// (and, for containers, an allocation) in the parsed value.
fn shapes() -> Vec<Shape> {
    let nested = |depth: usize| "[".repeat(depth) + "0" + &"]".repeat(depth);
    // The deepest element both parsers accept below the request's own
    // nesting (at most five levels: body, mutations, mutation, document,
    // container) within `serde_json`'s recursion limit (127 levels).
    let deepest = MAX_DEPTH - 8;
    vec![
        Shape::new("numbers [0,0,…]", "0"),
        Shape::new("empty strings [\"\",…]", "\"\""),
        Shape::new("short strings [\"a\",…]", "\"a\""),
        Shape::new("empty arrays [[],…]", "[]"),
        Shape::new("singleton arrays [[0],…]", "[0]"),
        Shape::new("nested arrays [[[0]]],…]", nested(3)),
        Shape::new("deep arrays [[[…0…]]],…]", nested(deepest)),
        Shape::new("empty objects [{},…]", "{}"),
        Shape::new("tiny objects [{\"\":0},…]", "{\"\":0}"),
        Shape::new("objects of arrays [{\"\":[0]},…]", "{\"\":[0]}"),
        Shape {
            name: "many keys {\"0\":0,…}",
            element: "0".to_owned(),
            keyed: true,
        },
    ]
}

/// What the API parses request text into.
#[derive(Debug, Clone, Copy)]
enum Target {
    /// `POST /data/query`: the shape is a parameter (`serde_json::Value`).
    QueryParams,
    /// `POST /data/mutate`: the shape is in a document
    /// (`liberty_value::Value`).
    MutateDocument,
    /// `POST /data/mutate`: the shape's elements are the mutations
    /// (`Vec<liberty_value::Value>`).
    Mutations,
}

impl Target {
    const ALL: [Self; 3] = [Self::QueryParams, Self::MutateDocument, Self::Mutations];

    fn text(self, shape: &Shape) -> String {
        let container = shape.container();
        match self {
            Self::QueryParams => format!(r#"{{"query":"*","params":{{"p":{container}}}}}"#),
            Self::MutateDocument => {
                format!(r#"{{"mutations":[{{"create":{{"_type":"t","p":{container}}}}}]}}"#)
            }
            Self::Mutations if shape.keyed => format!(r#"{{"mutations":[{container}]}}"#),
            Self::Mutations => format!(r#"{{"mutations":{container}}}"#),
        }
    }

    /// One slot of the largest container this target grows while parsing
    /// `shape`: a `serde_json` array element or object entry, or an entry
    /// of `liberty-value`'s scratch stack.
    fn slot_bytes(self, shape: &Shape) -> usize {
        match (self, shape.keyed) {
            // indexmap's entry: the hash, the key and the value.
            (Self::QueryParams, true) => {
                size_of::<u64>() + size_of::<String>() + size_of::<serde_json::Value>()
            }
            (Self::QueryParams, false) => size_of::<serde_json::Value>(),
            (_, true) => size_of::<(liberty_value::Str, liberty_value::Value)>(),
            (_, false) => size_of::<liberty_value::Value>(),
        }
    }

    /// Parses `text`; the value is dropped after the measurement.
    fn parse(self, text: &[u8]) -> Box<dyn std::any::Any> {
        match self {
            Self::QueryParams => Box::new(serde_json::from_slice::<QueryRequest>(text).unwrap()),
            Self::MutateDocument | Self::Mutations => Box::new(
                serde_json::from_slice::<MutateRequest<liberty_value::Value>>(text).unwrap(),
            ),
        }
    }
}

/// One measurement: bytes held per byte of text, in hundredths.
struct Measured {
    shape: &'static str,
    target: Target,
    text: usize,
    peak: usize,
    overlap: usize,
}

impl Measured {
    /// `(text + peak + overlap) / text`, in hundredths, rounded up.
    fn factor_hundredths(&self) -> usize {
        (self.text + self.peak + self.overlap) * 100 / self.text + 1
    }
}

fn measure(shape: &Shape, target: Target) -> Measured {
    let text = target.text(shape).into_bytes();
    let profiler = dhat::Profiler::builder().testing().build();
    let parsed = target.parse(&text);
    let peak = dhat::HeapStats::get().max_bytes;
    drop(parsed);
    drop(profiler);
    // The largest container's slots, plus the nesting the scratch stack
    // holds above them.
    let overlap = (shape.count() + MAX_DEPTH) * target.slot_bytes(shape);
    Measured {
        shape: shape.name,
        target,
        text: text.len(),
        peak,
        overlap,
    }
}

/// The allocator's rounding on top of the requested bytes, as a fraction:
/// `mimalloc` keeps four size classes per power of two, so a block holds at
/// most a quarter more than was asked for.
const ROUNDING: (usize, usize) = (5, 4);

/// Every shape into every target, rounded up to the allocator's size
/// classes, costs at most the factor the admission charges per byte of
/// text.
#[test]
fn parsed_request_text_stays_within_its_charge() {
    let factor = HttpLimits::PARSED_BYTES_PER_TEXT_BYTE;
    let mut measured: Vec<Measured> = shapes()
        .iter()
        .flat_map(|shape| Target::ALL.map(|target| measure(shape, target)))
        .collect();
    measured.sort_by_key(|m| std::cmp::Reverse(m.factor_hundredths()));
    for m in &measured {
        let f = m.factor_hundredths();
        println!(
            "{:>4}.{:02}x  {:<34} {:?}: text {} B, peak {} B, realloc overlap {} B",
            f / 100,
            f % 100,
            m.shape,
            m.target,
            m.text,
            m.peak,
            m.overlap
        );
    }
    let worst = &measured[0];
    let (more, of) = ROUNDING;
    let rounded = worst.factor_hundredths() * more / of;
    assert!(
        rounded <= factor * 100,
        "{} into {:?} holds {}/100 bytes per byte of text ({rounded}/100 in the allocator's \
         size classes), above the {factor} charged (HttpLimits::PARSED_BYTES_PER_TEXT_BYTE)",
        worst.shape,
        worst.target,
        worst.factor_hundredths()
    );
}
