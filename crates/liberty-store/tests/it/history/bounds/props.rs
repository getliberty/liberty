//! Property test: paginated `document_events` equals full single-pass derivation (EB1).

use std::num::NonZeroUsize;

use liberty_core::DocumentId;
use liberty_store::{EventsRequest, ReadAccess, Seq};
use proptest::prelude::*;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use time::OffsetDateTime;

use crate::commit::fixture::Lake;

#[derive(Debug, Clone, Copy)]
enum Op {
    CreateOrUpdate(usize),
    Publish(usize),
    Unpublish(usize),
    Discard(usize),
    DeleteAll,
}

const MEMBERS: [&str; 4] = ["p", "drafts.p", "versions.r1.p", "versions.r2.p"];

fn op_strategy() -> impl Strategy<Value = Op> {
    prop_oneof![
        4 => (0usize..4).prop_map(Op::CreateOrUpdate),
        2 => (1usize..4).prop_map(Op::Publish),
        1 => (1usize..4).prop_map(Op::Unpublish),
        2 => (1usize..4).prop_map(Op::Discard),
        1 => Just(Op::DeleteAll),
    ]
}

struct SeedRow {
    seq: i64,
    txn: String,
    doc_ids: Vec<String>,
    prev_revs: Vec<String>,
    effects: String,
}

fn ops_to_rows(ops: &[Op]) -> Vec<SeedRow> {
    let mut alive: [Option<String>; 4] = Default::default();
    let (mut out, mut seq) = (Vec::new(), 0_i64);
    for &op in ops {
        let Some(mut writes) = plan_op(op, &alive) else {
            continue;
        };
        writes.sort_by_key(|&(i, _)| MEMBERS[i]);
        seq += 1;
        let txn = format!("t{seq}");
        let (mut doc_ids, mut prev_revs, mut eff_parts) = (Vec::new(), Vec::new(), Vec::new());
        for (i, is_del) in writes {
            let id = MEMBERS[i];
            let prev = alive[i].take();
            prev_revs.push(prev.clone().unwrap_or_default());
            doc_ids.push(id.to_owned());
            let part = if is_del {
                format!(r#""{id}":{{"apply":[0,null],"revert":[0,{{"_id":"{id}","_type":"t"}}]}}"#)
            } else {
                alive[i] = Some(txn.clone());
                if prev.is_none() {
                    format!(
                        r#""{id}":{{"apply":[0,{{"_id":"{id}","_type":"t"}}],"revert":[0,null]}}"#
                    )
                } else {
                    format!(r#""{id}":{{"apply":[19,0],"revert":[19,0]}}"#)
                }
            };
            eff_parts.push(part);
        }
        out.push(SeedRow {
            seq,
            txn,
            doc_ids,
            prev_revs,
            effects: format!("{{{}}}", eff_parts.join(",")),
        });
    }
    out
}

fn plan_op(op: Op, alive: &[Option<String>; 4]) -> Option<Vec<(usize, bool)>> {
    let mut writes = Vec::new();
    match op {
        Op::CreateOrUpdate(i) => writes.push((i, false)),
        Op::Publish(i) if alive[i].is_some() => {
            writes.push((0, false));
            writes.push((i, true));
        }
        Op::Unpublish(i) if alive[0].is_some() => {
            writes.push((0, true));
            if alive[i].is_none() {
                writes.push((i, false));
            }
        }
        Op::Discard(i) if alive[i].is_some() => writes.push((i, true)),
        Op::DeleteAll => {
            for (i, r) in alive.iter().enumerate() {
                if r.is_some() {
                    writes.push((i, true));
                }
            }
        }
        _ => return None,
    }
    (!writes.is_empty()).then_some(writes)
}

async fn run_page_parity_case(
    lake: &Lake,
    rows: &[SeedRow],
    target: DocumentId,
    page_size: usize,
    access: ReadAccess,
) {
    let base_time = OffsetDateTime::UNIX_EPOCH + time::Duration::days(20_000);
    sqlx::query("TRUNCATE public.txn_docs, public.txn_seq, public.txn_index, public.txn_log")
        .execute(&lake.db)
        .await
        .unwrap();
    for SeedRow {
        seq,
        txn,
        doc_ids,
        prev_revs,
        effects,
    } in rows
    {
        let ts = base_time + time::Duration::seconds(*seq);
        sqlx::query(
            "INSERT INTO public.txn_index (dataset_id, txn_id, committed_at, hint_lsn, doc_ids, prev_revs)
             VALUES ($1, $2, $3, '0/1'::pg_lsn, $4, $5)",
        )
        .bind(lake.ds.id)
        .bind(txn)
        .bind(ts)
        .bind(doc_ids)
        .bind(prev_revs)
        .execute(&lake.db)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO public.txn_log (dataset_id, txn_id, committed_at, author, mutations, effects)
             VALUES ($1, $2, $3, 'u1', '[]', $4)",
        )
        .bind(lake.ds.id)
        .bind(txn)
        .bind(ts)
        .bind(effects)
        .execute(&lake.db)
        .await
        .unwrap();
        sqlx::query("INSERT INTO public.txn_seq (dataset_id, seq, txn_id) VALUES ($1, $2, $3)")
            .bind(lake.ds.id)
            .bind(seq)
            .bind(txn)
            .execute(&lake.db)
            .await
            .unwrap();
    }
    let whole = lake
        .store
        .document_events(
            &lake.ds,
            access.clone(),
            &EventsRequest {
                id: target.clone(),
                limit: NonZeroUsize::new(1_000).unwrap(),
                before: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(whole.next, None);
    let (mut paged, mut before) = (Vec::new(), None::<Seq>);
    loop {
        let page = lake
            .store
            .document_events(
                &lake.ds,
                access.clone(),
                &EventsRequest {
                    id: target.clone(),
                    limit: NonZeroUsize::new(page_size).unwrap(),
                    before,
                },
            )
            .await
            .unwrap();
        assert!(page.events.len() <= page_size);
        paged.extend(page.events);
        match page.next {
            Some(next) => before = Some(next),
            None => break,
        }
    }
    assert_eq!(
        paged, whole.events,
        "paged != whole for {target} (limit={page_size})"
    );
}

/// Property test: concatenating all paginated pages equals the whole unpaged derivation.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn events_pages_equal_the_whole_derivation(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = Lake::new(pool, &connect).await;
    let handle = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || {
        let mut runner = proptest::test_runner::TestRunner::new(proptest::test_runner::Config {
            cases: 24,
            failure_persistence: None,
            ..Default::default()
        });
        let strategy = (
            proptest::collection::vec(op_strategy(), 1..30),
            0usize..4,
            1usize..=5,
            any::<bool>(),
        );
        runner
            .run(&strategy, |(ops, target_idx, page_size, public_only)| {
                let rows = ops_to_rows(&ops);
                let access = if public_only {
                    ReadAccess::PublicRootIds
                } else {
                    ReadAccess::All
                };
                let target: DocumentId = MEMBERS[target_idx].parse().unwrap();
                handle.block_on(run_page_parity_case(
                    &lake, &rows, target, page_size, access,
                ));
                Ok(())
            })
            .unwrap();
    })
    .await
    .unwrap();
}
