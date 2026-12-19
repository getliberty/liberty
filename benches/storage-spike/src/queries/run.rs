//! Running one query once, with its fixed or varied parameters.

use anyhow::Result;
use sqlx::PgConnection;
use sqlx::types::time::OffsetDateTime;

use super::recheck::recheck;
use super::sql::{Q1, Q1B, Q2, Q2_ALL, Q2X, Q3, Q4, Q5, Q6_LIST, Q6_REFS, Query};
use crate::generate::{CATEGORIES, DATASET, Layout, PROJECT, Rng};

/// Fixed parameters (the measured runs) or per-run variation of type and offset (`--vary`).
fn list_params(layout: &Layout, rng: &mut Rng, vary: bool) -> (&'static str, i64) {
    const OFFSETS: [i64; 7] = [0, 0, 0, 50, 200, 1_000, 5_000];
    if !vary {
        return ("article", 0);
    }
    let types = layout.types();
    (
        types[rng.below(types.len() as u64) as usize],
        OFFSETS[rng.below(7) as usize],
    )
}

fn random_category(layout: &Layout, rng: &mut Rng) -> String {
    layout.id_of_slot(rng.below(CATEGORIES))
}

/// Runs one query once; returns the number of result rows (or candidates, for `Q2bAll`).
pub(super) async fn run_once(
    c: &mut PgConnection,
    q: Query,
    layout: &Layout,
    rng: &mut Rng,
    vary: bool,
) -> Result<usize> {
    type ListRow = (String, Option<String>, OffsetDateTime);
    let text = |sql: &'static str| {
        sqlx::query_scalar::<_, String>(sql)
            .bind(PROJECT)
            .bind(DATASET)
    };
    Ok(match q {
        Query::Q1 | Query::Q1b => {
            let sql = if q == Query::Q1 { Q1 } else { Q1B };
            let (ty, off) = list_params(layout, rng, vary);
            let rows: Vec<ListRow> = sqlx::query_as(sql)
                .bind(PROJECT)
                .bind(DATASET)
                .bind(ty)
                .bind(off)
                .fetch_all(&mut *c)
                .await?;
            rows.len()
        }
        Query::Q2 | Query::Q2x => {
            let sql = if q == Query::Q2 { Q2 } else { Q2X };
            text(sql)
                .bind(random_category(layout, rng))
                .fetch_all(&mut *c)
                .await?
                .len()
        }
        Query::Q2bLimit => {
            let cat = random_category(layout, rng);
            let rows = text(Q2X).bind(&cat).fetch_all(&mut *c).await?;
            recheck(rows, &cat, true)?
        }
        Query::Q2bAll => {
            let cat = random_category(layout, rng);
            let rows = text(Q2_ALL).bind(&cat).fetch_all(&mut *c).await?;
            let n = rows.len();
            recheck(rows, &cat, true)?;
            n
        }
        Query::Q3 => {
            let (id, _) = layout.id_at(rng.below(layout.total()));
            usize::from(text(Q3).bind(id).fetch_optional(&mut *c).await?.is_some())
        }
        Query::Q4 => text(Q4).fetch_all(&mut *c).await?.len(),
        Query::Q5 | Query::Q5x => {
            let (ty, off) = list_params(layout, rng, vary);
            text(Q5).bind(ty).bind(off).fetch_all(&mut *c).await?.len()
        }
        Query::Q6 => {
            let (ty, off) = list_params(layout, rng, vary);
            let list: Vec<(Option<String>, Option<String>)> = sqlx::query_as(Q6_LIST)
                .bind(PROJECT)
                .bind(DATASET)
                .bind(ty)
                .bind(off)
                .fetch_all(&mut *c)
                .await?;
            let mut ids: Vec<String> = list.iter().filter_map(|r| r.1.clone()).collect();
            ids.sort();
            ids.dedup();
            let refs: Vec<(String, Option<String>)> = sqlx::query_as(Q6_REFS)
                .bind(PROJECT)
                .bind(DATASET)
                .bind(&ids)
                .fetch_all(&mut *c)
                .await?;
            let names: std::collections::HashMap<_, _> = refs.into_iter().collect();
            list.iter()
                .filter(|r| r.1.as_ref().and_then(|id| names.get(id)).is_some())
                .count()
        }
    })
}
