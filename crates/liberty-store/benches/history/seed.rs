//! Synthetic dataset seeding for the history benchmarks (HB2, HB3, EB1).

use liberty_core::Timestamp;
use liberty_mendoza::{create_double_patch, create_patch};
use liberty_value::{Object, Value};
use sqlx::PgPool;
use time::OffsetDateTime;

pub(crate) const HB2_REVS: usize = 5_000;
pub(crate) const HB3_WRITES: usize = 5_000;
pub(crate) const EB1_WRITES: usize = 10_000;

struct LogBatch {
    seqs: Vec<i64>,
    txn_ids: Vec<String>,
    times: Vec<OffsetDateTime>,
    doc_ids: Vec<String>,
    prev_revs: Vec<String>,
    effects: Vec<String>,
}

/// Builds a realistic ~10 KB Sanity Portable Text document at revision `step`.
fn portable_text_doc(step: usize) -> Value {
    let blocks: Vec<_> = (0..50)
        .map(|idx| {
            let text = if idx == step % 50 {
                format!("Edited paragraph {idx} at revision {step}: the quick brown fox jumps.")
            } else {
                format!("Paragraph {idx} body content with steady Sanity Portable Text payload.")
            };
            serde_json::json!({
                "_type": "block",
                "_key": format!("blk{idx:03}"),
                "style": "normal",
                "markDefs": [],
                "children": [{
                    "_type": "span",
                    "_key": format!("spn{idx:03}"),
                    "text": text,
                    "marks": []
                }]
            })
        })
        .collect();
    let json = serde_json::json!({
        "_id": "article-hb2",
        "_type": "article",
        "_createdAt": "2026-01-01T00:00:00Z",
        "_updatedAt": format!("2026-01-01T00:{:02}:{:02}Z", (step / 60) % 60, step % 60),
        "title": format!("Benchmark article revision {step}"),
        "slug": { "_type": "slug", "current": "benchmark-article" },
        "body": blocks,
    });
    Value::from_slice(json.to_string().as_bytes()).expect("valid doc json")
}

fn effects_json(doc_id: &str, before: &Value, after: &Value) -> String {
    let (apply, revert) = match (before, after) {
        (Value::Null, a) => (
            create_patch(&Value::Null, a).expect("create apply"),
            create_patch(a, &Value::Null).expect("create revert"),
        ),
        (b, Value::Null) => (
            create_patch(b, &Value::Null).expect("delete apply"),
            create_patch(&Value::Null, b).expect("delete revert"),
        ),
        (b, a) => create_double_patch(b, a).expect("update double patch"),
    };
    let (mut pair, mut root) = (Object::new(), Object::new());
    pair.insert("apply", apply.to_value());
    pair.insert("revert", revert.to_value());
    root.insert(doc_id, Value::Object(pair));
    Value::Object(root).to_json_string()
}

async fn insert_log_batch(pool: &PgPool, ds_id: i32, b: &LogBatch) {
    sqlx::query(
        "INSERT INTO public.txn_index (dataset_id, txn_id, committed_at, hint_lsn, doc_ids, prev_revs)
         SELECT $1, t, ts, '0/1'::pg_lsn, ARRAY[d], ARRAY[p]
           FROM unnest($2::text[], $3::timestamptz[], $4::text[], $5::text[]) AS u(t, ts, d, p)",
    )
    .bind(ds_id)
    .bind(&b.txn_ids)
    .bind(&b.times)
    .bind(&b.doc_ids)
    .bind(&b.prev_revs)
    .execute(pool)
    .await
    .expect("insert txn_index");
    sqlx::query(
        "INSERT INTO public.txn_log (dataset_id, txn_id, committed_at, author, mutations, effects)
         SELECT $1, t, ts, 'u1', '[]', e
           FROM unnest($2::text[], $3::timestamptz[], $4::text[]) AS u(t, ts, e)",
    )
    .bind(ds_id)
    .bind(&b.txn_ids)
    .bind(&b.times)
    .bind(&b.effects)
    .execute(pool)
    .await
    .expect("insert txn_log");
    sqlx::query(
        "INSERT INTO public.txn_seq (dataset_id, seq, txn_id)
         SELECT $1, s, t FROM unnest($2::bigint[], $3::text[]) AS u(s, t)",
    )
    .bind(ds_id)
    .bind(&b.seqs)
    .bind(&b.txn_ids)
    .execute(pool)
    .await
    .expect("insert txn_seq");
}

pub(crate) async fn seed_hb2(pool: &PgPool, ds_id: i32) {
    let base_time = OffsetDateTime::UNIX_EPOCH + time::Duration::days(20_000);
    let mut prev_doc = Value::Null;
    let mut batch = LogBatch {
        seqs: Vec::with_capacity(HB2_REVS),
        txn_ids: Vec::with_capacity(HB2_REVS),
        times: Vec::with_capacity(HB2_REVS),
        doc_ids: Vec::with_capacity(HB2_REVS),
        prev_revs: Vec::with_capacity(HB2_REVS),
        effects: Vec::with_capacity(HB2_REVS),
    };
    for step in 1..=HB2_REVS {
        let next_doc = portable_text_doc(step);
        batch
            .effects
            .push(effects_json("article-hb2", &prev_doc, &next_doc));
        let step_i64 = i64::try_from(step).expect("step fits in i64");
        batch.seqs.push(step_i64);
        batch.txn_ids.push(format!("hb2-{step:05}"));
        batch
            .times
            .push(base_time + time::Duration::seconds(step_i64));
        batch.doc_ids.push("article-hb2".to_owned());
        batch.prev_revs.push(if step == 1 {
            String::new()
        } else {
            format!("hb2-{:05}", step - 1)
        });
        prev_doc = next_doc;
    }
    if let Value::Object(obj) = &mut prev_doc {
        obj.insert("_rev", Value::String(format!("hb2-{HB2_REVS:05}").into()));
    }
    let body_text = prev_doc.to_json_string();
    assert!(
        body_text.len() >= 10_000,
        "doc size {} < 10 KB",
        body_text.len()
    );
    sqlx::query(
        "INSERT INTO public.documents (dataset_id, id, type, rev, body, idx, created_at, updated_at)
         VALUES ($1, 'article-hb2', 'article', $2, $3, liberty_sql.shadow($3::jsonb), $4, $5)",
    )
    .bind(ds_id)
    .bind(format!("hb2-{HB2_REVS:05}"))
    .bind(&body_text)
    .bind(batch.times[0])
    .bind(*batch.times.last().expect("non-empty"))
    .execute(pool)
    .await
    .expect("insert final hb2 doc");
    insert_log_batch(pool, ds_id, &batch).await;
}

pub(crate) async fn seed_family_writes(pool: &PgPool, ds_id: i32, count: usize) -> Timestamp {
    let base_time = OffsetDateTime::UNIX_EPOCH + time::Duration::days(20_000);
    let mut batch = LogBatch {
        seqs: Vec::with_capacity(count),
        txn_ids: Vec::with_capacity(count),
        times: Vec::with_capacity(count),
        doc_ids: Vec::with_capacity(count),
        prev_revs: Vec::with_capacity(count),
        effects: Vec::with_capacity(count),
    };
    let (mut last_pub, mut last_draft) = (String::new(), String::new());
    let pub_a: Value = r#"{"_id":"hot","_type":"post","n":1}"#.parse().expect("pub a");
    let pub_b: Value = r#"{"_id":"hot","_type":"post","n":2}"#.parse().expect("pub b");
    let draft_a: Value = r#"{"_id":"drafts.hot","_type":"post","n":1}"#
        .parse()
        .expect("draft a");
    let draft_b: Value = r#"{"_id":"drafts.hot","_type":"post","n":2}"#
        .parse()
        .expect("draft b");
    let pub_create = effects_json("hot", &Value::Null, &pub_a);
    let pub_a_to_b = effects_json("hot", &pub_a, &pub_b);
    let pub_b_to_a = effects_json("hot", &pub_b, &pub_a);
    let draft_create = effects_json("drafts.hot", &Value::Null, &draft_a);
    let draft_a_to_b = effects_json("drafts.hot", &draft_a, &draft_b);
    let draft_b_to_a = effects_json("drafts.hot", &draft_b, &draft_a);
    let (mut pub_n, mut draft_n) = (0_usize, 0_usize);
    for step in 1..=count {
        let txn = format!("w-{step:05}");
        let (doc, prev, eff) = if step % 2 == 0 {
            let eff = match draft_n {
                0 => draft_create.clone(),
                n if n % 2 == 1 => draft_a_to_b.clone(),
                _ => draft_b_to_a.clone(),
            };
            draft_n += 1;
            ("drafts.hot", &mut last_draft, eff)
        } else {
            let eff = match pub_n {
                0 => pub_create.clone(),
                n if n % 2 == 1 => pub_a_to_b.clone(),
                _ => pub_b_to_a.clone(),
            };
            pub_n += 1;
            ("hot", &mut last_pub, eff)
        };
        batch.prev_revs.push(prev.clone());
        prev.clone_from(&txn);
        let step_i64 = i64::try_from(step).expect("step fits in i64");
        batch.seqs.push(step_i64);
        batch.txn_ids.push(txn);
        batch
            .times
            .push(base_time + time::Duration::seconds(step_i64));
        batch.doc_ids.push(doc.to_owned());
        batch.effects.push(eff);
    }
    insert_log_batch(pool, ds_id, &batch).await;
    Timestamp::try_from(base_time).expect("valid before timestamp")
}
