//! Asset-document URL/path rewriting and project-scoped blob claim renewal
//! during dataset forks.
//!
//! Liberty shares content-addressed blobs across datasets of the same project
//! via `public.asset_claims (project_id, sha256)` and `public.asset_documents`
//! (a view over `public.documents`), so forking copies zero blob bytes. Rewriting
//! `path` and `url` on copied `sanity.imageAsset` / `sanity.fileAsset` documents
//! keeps CDN URLs pointed at the target dataset (critical when the source is
//! private or later deleted). Renewing or re-inserting `asset_claims` under a
//! `FOR SHARE` lock on live `asset_blobs` (matching `gc_release`'s `asset_blobs`
//! -> `asset_claims` lock order) prevents GC races and fails closed when a
//! resurrected asset's blob is missing or already deleting.

use liberty_core::{DatasetName, ProjectId};
use liberty_value::Value;
use sqlx::PgConnection;

use crate::error::StoreError;
use crate::manage::scope::TenantScope;

/// Whether `doc_type` is an asset document whose `path` and `url` embed the
/// dataset name (`sanity.imageAsset` or `sanity.fileAsset`).
pub(super) fn is_asset_type(doc_type: &str) -> bool {
    matches!(doc_type, "sanity.imageAsset" | "sanity.fileAsset")
}

/// Rewrites top-level `path` and `url` fields of a `sanity.imageAsset` or
/// `sanity.fileAsset` document from `source` to `target` in place, preserving
/// JSON key order. Returns `true` if either field was modified.
pub(super) fn rewrite_asset_location(
    doc: &mut Value,
    project: &ProjectId,
    source: &DatasetName,
    target: &DatasetName,
) -> bool {
    let Some(segment) = doc
        .get("_type")
        .and_then(Value::as_str)
        .and_then(cdn_segment)
    else {
        return false;
    };
    let old_prefix = format!("{segment}/{project}/{source}/");
    let new_prefix = format!("{segment}/{project}/{target}/");
    let mut changed = false;
    if let Some(slot) = doc.get_mut("path")
        && let Some(path) = slot.as_str()
        && let Some(rest) = path.strip_prefix(&old_prefix)
    {
        *slot = format!("{new_prefix}{rest}").into();
        changed = true;
    }
    let old_segment = format!("/{old_prefix}");
    let new_segment = format!("/{new_prefix}");
    if let Some(slot) = doc.get_mut("url")
        && let Some(url) = slot.as_str()
        && let Some(rewritten) = rewrite_url(url, &old_segment, &new_segment)
    {
        *slot = rewritten.into();
        changed = true;
    }
    changed
}

fn cdn_segment(doc_type: &str) -> Option<&'static str> {
    match doc_type {
        "sanity.imageAsset" => Some("images"),
        "sanity.fileAsset" => Some("files"),
        _ => None,
    }
}

fn rewrite_url(url: &str, old_segment: &str, new_segment: &str) -> Option<String> {
    let (base, file) = url.rsplit_once(old_segment)?;
    if file.is_empty() || file.contains('/') {
        return None;
    }
    Some(format!("{base}{new_segment}{file}"))
}

/// Locks referenced live `asset_blobs` `FOR SHARE` in canonical signed-prefix
/// `blob_lock_key` order (`(get_byte(b.sha256, 0) < 128), b.sha256`, matching
/// `purge::release_claims_batch`), renews or re-inserts `public.asset_claims`
/// in `(project_id, sha256)` order, and fails closed with
/// [`StoreError::ForkAssetUnavailable`] if any asset document in `target_id`
/// lacks a live stored blob.
pub(super) async fn renew_asset_claims(
    conn: &mut PgConnection,
    scope: &TenantScope,
    project: &ProjectId,
    target_id: i32,
) -> Result<(), StoreError> {
    let projects = scope.project_ids();
    lock_and_upsert_claims(conn, &projects, project, target_id).await?;
    if let Some(asset_id) = find_unavailable_asset(conn, &projects, project, target_id).await? {
        return Err(StoreError::ForkAssetUnavailable(asset_id));
    }
    Ok(())
}

async fn lock_and_upsert_claims(
    conn: &mut PgConnection,
    projects: &[&str],
    project: &ProjectId,
    target_id: i32,
) -> Result<(), StoreError> {
    sqlx::query!(
        r#"WITH locked AS (
             SELECT p.project_id, b.sha256
             FROM public.projects p
             JOIN public.live_datasets d ON d.project_id = p.project_id AND d.dataset_id = $3
             JOIN public.asset_documents ad ON ad.dataset_id = d.dataset_id
             JOIN public.asset_blobs b ON ad.sha1_hex = (encode(b.sha1, 'hex') COLLATE "C")
             WHERE p.project_id = ANY($1) AND p.project_id = $2
               AND b.stored_at IS NOT NULL
               AND b.deleting_since IS NULL
             ORDER BY (get_byte(b.sha256, 0) < 128), b.sha256
             FOR SHARE OF b
           )
           INSERT INTO public.asset_claims (project_id, sha256, last_claimed)
           SELECT DISTINCT project_id, sha256, statement_timestamp()
           FROM locked
           ORDER BY project_id, sha256
           ON CONFLICT (project_id, sha256) DO UPDATE
           SET last_claimed = statement_timestamp()"#,
        projects as &[&str],
        project.as_ref(),
        target_id,
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

async fn find_unavailable_asset(
    conn: &mut PgConnection,
    projects: &[&str],
    project: &ProjectId,
    target_id: i32,
) -> Result<Option<String>, StoreError> {
    Ok(sqlx::query_scalar!(
        r#"SELECT ad.id AS "id!"
           FROM public.asset_documents ad
           JOIN public.live_datasets d ON d.dataset_id = ad.dataset_id
           JOIN public.projects p ON p.project_id = d.project_id
           WHERE p.project_id = ANY($1) AND p.project_id = $2
             AND d.dataset_id = $3
             AND NOT EXISTS (
               SELECT 1 FROM public.asset_blobs b
               WHERE ad.sha1_hex = (encode(b.sha1, 'hex') COLLATE "C")
                 AND b.stored_at IS NOT NULL
                 AND b.deleting_since IS NULL
             )
           ORDER BY ad.id
           LIMIT 1"#,
        projects as &[&str],
        project.as_ref(),
        target_id,
    )
    .fetch_optional(&mut *conn)
    .await?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrites_image_and_file_asset_locations_preserving_key_order() {
        let project: ProjectId = "p1".parse().unwrap();
        let source: DatasetName = "production".parse().unwrap();
        let target: DatasetName = "staging".parse().unwrap();

        let mut img = Value::from_slice(
            br#"{"_id":"image-abc-10x10-png","_type":"sanity.imageAsset","path":"images/p1/production/abc-10x10.png","url":"https://cdn.example.test/images/p1/production/abc-10x10.png","description":"kept images/p1/production/abc-10x10.png"}"#,
        )
        .unwrap();
        assert!(rewrite_asset_location(&mut img, &project, &source, &target));
        assert_eq!(
            img.to_json_string(),
            r#"{"_id":"image-abc-10x10-png","_type":"sanity.imageAsset","path":"images/p1/staging/abc-10x10.png","url":"https://cdn.example.test/images/p1/staging/abc-10x10.png","description":"kept images/p1/production/abc-10x10.png"}"#
        );

        let mut file = Value::from_slice(
            br#"{"_id":"file-def-pdf","_type":"sanity.fileAsset","path":"files/p1/production/def.pdf","url":"http://localhost:7350/files/p1/production/def.pdf"}"#,
        )
        .unwrap();
        assert!(rewrite_asset_location(
            &mut file, &project, &source, &target
        ));
        assert_eq!(
            file.get("path").and_then(Value::as_str),
            Some("files/p1/staging/def.pdf")
        );
        assert_eq!(
            file.get("url").and_then(Value::as_str),
            Some("http://localhost:7350/files/p1/staging/def.pdf")
        );
    }

    #[test]
    fn ignores_non_asset_documents() {
        let project: ProjectId = "p1".parse().unwrap();
        let source: DatasetName = "production".parse().unwrap();
        let target: DatasetName = "staging".parse().unwrap();
        let mut doc = Value::from_slice(
            br#"{"_id":"post-1","_type":"post","path":"images/p1/production/x.png","url":"https://cdn.example.test/images/p1/production/x.png"}"#,
        )
        .unwrap();
        assert!(!rewrite_asset_location(
            &mut doc, &project, &source, &target
        ));
        assert_eq!(
            doc.get("path").and_then(Value::as_str),
            Some("images/p1/production/x.png")
        );
    }
}
