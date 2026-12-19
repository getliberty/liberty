//! One generated document, the shape Studio would store: its words,
//! keys, revisions, timestamps and type-specific fields.

use anyhow::{Context as _, Result};
use serde_json::{Value, json};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use super::layout::{CATEGORIES, Layout};
use super::rng::Rng;

/// 2026-12-01T00:00:00Z: the fixed "now" of the generated data.
pub const NOW: i64 = 1_796_083_200;

const SYLLABLES: [&str; 20] = [
    "ka", "lo", "mi", "ra", "te", "no", "su", "vi", "de", "pa", "shi", "to", "re", "an", "el",
    "or", "um", "ex", "in", "qu",
];
const RUSTY: [&str; 5] = ["rust", "rusty", "rustacean", "rustic", "rustle"];

fn word(rng: &mut Rng) -> String {
    if rng.unit() < 0.0006 {
        return RUSTY[rng.below(5) as usize].to_owned();
    }
    let n = 2 + rng.below(2);
    (0..n).map(|_| SYLLABLES[rng.below(20) as usize]).collect()
}

fn words(rng: &mut Rng, min: u64, max: u64) -> String {
    let n = min + rng.below(max - min + 1);
    (0..n).map(|_| word(rng)).collect::<Vec<_>>().join(" ")
}

fn key(rng: &mut Rng) -> String {
    format!("{:012x}", rng.next_u64() & 0xFFFF_FFFF_FFFF)
}

pub fn rev(rng: &mut Rng) -> String {
    format!("{:016x}{:06x}", rng.next_u64(), rng.next_u64() & 0xFF_FFFF)
}

/// `unix` seconds as an RFC 3339 UTC timestamp; an error outside the years
/// RFC 3339 can write (0 to 9999).
pub fn ts(unix: i64) -> Result<String> {
    OffsetDateTime::from_unix_timestamp(unix)
        .with_context(|| format!("unix time {unix} is out of range"))?
        .format(&Rfc3339)
        .with_context(|| format!("unix time {unix} has no RFC 3339 form"))
}

fn blocks(rng: &mut Rng, n: u64) -> Value {
    let v: Vec<Value> = (0..n)
        .map(|_| {
            json!({"_type": "block", "_key": key(rng), "style": "normal", "markDefs": [],
                "children": [{"_type": "span", "_key": key(rng), "text": words(rng, 22, 30), "marks": []}]})
        })
        .collect();
    Value::Array(v)
}

/// One generated document, the shape Studio would store.
pub struct GenDoc {
    pub id: String,
    pub ty: &'static str,
    pub rev: String,
    pub updated_at: String,
    pub doc: Value,
}

/// Document `k` of `layout`; an error only when a generated timestamp has
/// no RFC 3339 form.
pub fn document(layout: &Layout, k: u64) -> Result<GenDoc> {
    let mut rng = Rng::new(k);
    let (id, ty) = layout.id_at(k);
    let draft = k >= layout.published;
    let age = if draft {
        rng.below(7 * 86_400)
    } else {
        rng.below(730 * 86_400)
    };
    let updated = NOW - age as i64;
    let created = updated - rng.below(365 * 86_400) as i64;
    let (rev, updated_at) = (rev(&mut rng), ts(updated)?);
    let title = {
        let t = words(&mut rng, 4, 8);
        let mut c = t.chars();
        c.next().map_or_else(String::new, |f| {
            f.to_uppercase().chain(c).collect::<String>()
        })
    };
    let mut doc = json!({
        "_id": id, "_type": ty, "_rev": rev, "_createdAt": ts(created)?, "_updatedAt": updated_at,
    });
    let extra = match ty {
        "article" => {
            let cat = (CATEGORIES as f64 * rng.unit().powi(2)) as u64; // skewed: category 0 ≈ 10%
            let tags: Vec<Value> = (0..2 + rng.below(3))
                .map(|_| json!({"_type": "reference", "_key": key(&mut rng), "_ref": layout.random_id_of("tag", &mut rng)}))
                .collect();
            let mut meta =
                json!({"description": words(&mut rng, 10, 16), "noindex": rng.below(10) == 0});
            if rng.below(10) != 0 {
                meta["priority"] = json!(rng.below(1000));
            }
            json!({
                "title": title,
                "slug": {"_type": "slug", "current": title.to_lowercase().replace(' ', "-")},
                "publishedAt": ts(NOW - rng.below(5 * 365 * 86_400) as i64)?,
                "author": {"_type": "reference", "_ref": layout.random_id_of("author", &mut rng)},
                "category": {"_type": "reference", "_ref": layout.id_of_slot(cat)},
                "tags": tags,
                "seo": {"meta": meta, "keywords": [word(&mut rng), word(&mut rng), word(&mut rng)]},
                "excerpt": words(&mut rng, 15, 25),
                "body": blocks(&mut rng, 4),
            })
        }
        "author" | "person" => json!({
            "name": words(&mut rng, 2, 3), "email": format!("{}@example.com", word(&mut rng)),
            "bio": blocks(&mut rng, 6),
        }),
        _ => json!({
            "title": title, "description": words(&mut rng, 15, 25),
            "featured": rng.below(2) == 0, "rank": rng.below(10_000), "body": blocks(&mut rng, 5),
        }),
    };
    if let (Some(d), Value::Object(e)) = (doc.as_object_mut(), extra) {
        d.extend(e);
    }
    Ok(GenDoc {
        id,
        ty,
        rev,
        updated_at,
        doc,
    })
}
