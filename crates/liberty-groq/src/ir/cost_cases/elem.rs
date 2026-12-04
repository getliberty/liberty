//! Large shared probe parameters (`Elem`) used by cost-case probes so every
//! registered function pays for work that grows with its input.

use serde_json::{Value as Json, json};

const MIB: usize = 1 << 20;

/// The shared parameter each element of a probe is.
#[derive(Clone, Copy, strum::IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub(super) enum Elem {
    /// 1 MiB of text.
    Text,
    /// 64 Ki numbers.
    Numbers,
    /// A portable-text block whose one span holds 1 MiB of text.
    Block,
    /// A document whose `_id` is a 1 MiB version id.
    Doc,
    /// A document whose `_system.variants[0]._ref` holds 1 MiB of text.
    VariantDoc,
    /// A polygon of 4 Ki vertices.
    Polygon,
}

impl Elem {
    pub(super) fn name(self) -> &'static str {
        self.into()
    }

    pub(super) fn value(self) -> Json {
        let text = || "x".repeat(MIB);
        match self {
            Self::Text => json!(text()),
            Self::Numbers => json!((0..64 * 1024).collect::<Vec<u32>>()),
            Self::Block => {
                json!({"_type": "block", "children": [{"_type": "span", "text": text()}]})
            }
            Self::Doc => json!({"_id": format!("versions.r.{}", text())}),
            Self::VariantDoc => json!({
                "_id": "v",
                "_system": {"variants": [{"_key": "k", "_ref": format!("_.variants.{}", text())}]}
            }),
            Self::Polygon => {
                let mut ring: Vec<[f64; 2]> = (0..4096)
                    .map(|i| {
                        let angle = f64::from(i) / 4096.0 * std::f64::consts::TAU;
                        [angle.cos(), angle.sin()]
                    })
                    .collect();
                ring.push([1.0, 0.0]);
                json!({"type": "Polygon", "coordinates": [ring]})
            }
        }
    }
}
