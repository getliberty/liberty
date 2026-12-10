//! `import_archive` end to end against PostgreSQL and an in-memory blob
//! store: ids, timestamps, references and system documents (plan M6-I1,
//! Q4, Q6, Q7). The target dataset (Q9): `target`. Asset failures and
//! rehash: `asset_stage`.

use liberty_import::{
    CrossDatasetReferences, Error, ImportStatus, MismatchedAssets, SystemDocuments,
};
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::support::{CDN, Export, env, options, png, sha1_of};

const PDF: &[u8] = b"%PDF-1.7 exported";

fn corpus() -> (Export, String, String) {
    let (png, png_sha) = png();
    let pdf_sha = sha1_of(PDF);
    let docs = [
        json!({"_id": "post-1", "_type": "post", "title": "One",
            "cover": {"_type": "image", "caption": "c", "_sanityAsset": format!("image@file://./images/{png_sha}-1x1.png")},
            "manual": {"_sanityAsset": format!("file@file://./files/{pdf_sha}.pdf")}}),
        json!({"_id": "drafts.post-1", "_type": "post", "title": "One (draft)"}),
        json!({"_id": "versions.r1.post-1", "_type": "post", "title": "One (r1)"}),
    ];
    let assets = json!({
        format!("image-{png_sha}"): {"originalFilename": "dot.png", "label": "hero", "_createdAt": "2020-01-01T00:00:00Z", "_updatedAt": "2020-01-02T00:00:00Z"},
        format!("file-{pdf_sha}"): {"originalFilename": "manual.pdf", "title": "Manual"},
    });
    let export = Export::new(&docs.map(|d| d.to_string()))
        .assets_json(&assets.to_string())
        .asset("files", &format!("{pdf_sha}.pdf"), PDF)
        .asset("images", &format!("{png_sha}-1x1.png"), &png);
    (export, png_sha, pdf_sha)
}

#[sqlx::test(migrations = false)]
async fn imports_corpus_with_ids_and_asset_paths_preserved(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = env(pool, connect).await;
    let (export, png_sha, pdf_sha) = corpus();
    let report = env.import(export.path(), &options()).await.unwrap();
    assert_eq!(report.status, ImportStatus::Complete, "{report}");
    assert_eq!(report.documents.written, 3);
    assert_eq!(report.assets.created, 2);
    for id in ["post-1", "drafts.post-1", "versions.r1.post-1"] {
        assert!(env.body(id).await.is_some(), "{id} imported");
    }
    let post = env.body("post-1").await.unwrap();
    let image_id = format!("image-{png_sha}-1x1-png");
    assert_eq!(
        post["cover"],
        json!({"_type": "image", "caption": "c", "asset": {"_ref": image_id, "_type": "reference"}})
    );
    let file_id = format!("file-{pdf_sha}-pdf");
    assert_eq!(
        post["manual"],
        json!({"_type": "file", "asset": {"_ref": file_id, "_type": "reference"}})
    );
    let image = env.body(&image_id).await.expect("image asset document");
    assert_eq!(
        image["path"],
        format!("images/p1/production/{png_sha}-1x1.png")
    );
    assert_eq!(
        image["url"],
        format!("{CDN}/images/p1/production/{png_sha}-1x1.png")
    );
    assert_eq!(image["label"], "hero");
    assert_eq!(image["_createdAt"], "2020-01-01T00:00:00Z");
    let file = env.body(&file_id).await.expect("file asset document");
    assert_eq!(file["path"], format!("files/p1/production/{pdf_sha}.pdf"));
    assert_eq!(file["title"], "Manual");
    assert_eq!(file["originalFilename"], "manual.pdf");
}

#[sqlx::test(migrations = false)]
async fn timestamps_are_kept_exactly(pool: PgPoolOptions, connect: PgConnectOptions) {
    let env = env(pool, connect).await;
    let doc = json!({"_id": "old", "_type": "post", "_rev": "exported-rev",
        "_createdAt": "2019-05-06T07:08:09Z", "_updatedAt": "2021-02-03T04:05:06.789Z"});
    let export = Export::new(&[doc.to_string()]);
    let report = env.import(export.path(), &options()).await.unwrap();
    let stored = env.body("old").await.unwrap();
    assert_eq!(stored["_createdAt"], "2019-05-06T07:08:09Z");
    assert_eq!(stored["_updatedAt"], "2021-02-03T04:05:06.789Z");
    assert_ne!(stored["_rev"], "exported-rev", "{report}");
}

#[sqlx::test(migrations = false)]
async fn strong_references_are_strong_after_one_write(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = env(pool, connect).await;
    let docs = [
        json!({"_id": "author-1", "_type": "author"}),
        json!({"_id": "book-1", "_type": "book", "author": {"_ref": "author-1", "_type": "reference"},
            "editor": {"_ref": "author-1", "_type": "reference", "_weak": true}}),
    ];
    let export = Export::new(&docs.map(|d| d.to_string()));
    env.import(export.path(), &options()).await.unwrap();
    let book = env.body("book-1").await.unwrap();
    assert_eq!(
        book["author"],
        json!({"_ref": "author-1", "_type": "reference"})
    );
    assert_eq!(book["editor"]["_weak"], true, "weak stays weak");
    assert_eq!(env.transactions_of("book-1").await, 1);
    assert_eq!(env.transactions_of("author-1").await, 1);
}

#[sqlx::test(migrations = false)]
async fn cross_dataset_refs_follow_the_cli_rules(pool: PgPoolOptions, connect: PgConnectOptions) {
    let env = env(pool, connect).await;
    let docs = [json!({"_id": "a", "_type": "t",
        "cross": {"_ref": "x", "_type": "crossDatasetReference", "_dataset": "other", "_projectId": "old"},
        "plain": {"_ref": "b"}})];
    let export = Export::new(&docs.map(|d| d.to_string()));
    let refused = env.import(export.path(), &options()).await.unwrap_err();
    assert!(
        refused
            .to_string()
            .contains("--skip-cross-dataset-references"),
        "a missing target dataset is refused as the CLI does: {refused}"
    );
    crate::support::dataset(&env.store, "other").await;
    let mut retry = options();
    retry.resume = match refused {
        Error::Interrupted { job, .. } => Some(job),
        other => panic!("expected an interrupted job, got {other}"),
    };
    let report = env.import(export.path(), &retry).await.unwrap();
    let a = env.body("a").await.unwrap();
    assert_eq!(a["cross"]["_projectId"], "p1");
    assert_eq!(a["plain"], json!({"_ref": "b", "_type": "reference"}));
    assert_eq!(report.references.cleaned, 2);

    let skipping = env.store.clone();
    let other = crate::support::dataset(&skipping, "skipping").await;
    let mut opts = options();
    opts.cross_dataset_references = CrossDatasetReferences::Skip;
    let report = env.import_into(&other, export.path(), &opts).await.unwrap();
    let a = env.body_in(&other, "a").await.unwrap();
    assert!(a.get("cross").is_none(), "{a}");
    assert_eq!(report.references.cross_dataset_dropped, 1);
}

#[sqlx::test(migrations = false)]
async fn system_documents_are_skipped_and_counted(pool: PgPoolOptions, connect: PgConnectOptions) {
    let env = env(pool, connect).await;
    let docs = [
        json!({"_id": "_.groups.editors", "_type": "system.group"}),
        json!({"_id": "_.groups.admins", "_type": "system.group"}),
        json!({"_id": "_.retention.x", "_type": "system.retention"}),
        json!({"_id": "kept", "_type": "t"}),
    ];
    let export = Export::new(&docs.map(|d| d.to_string()));
    let report = env.import(export.path(), &options()).await.unwrap();
    assert_eq!(report.documents.written, 1);
    let skipped = &report.system_documents.skipped;
    assert_eq!(skipped.get("_.retention"), Some(&1), "{report}");
    assert_eq!(report.system_documents.projected.total, 2, "{report}");
    assert!(env.body("_.groups.editors").await.is_none());
    assert!(report.to_string().contains("liberty role"), "{report}");

    // `_.groups.*` are projections of Liberty's roles: never written,
    // even with `--allow-system-documents` (review I5).
    let other = crate::support::dataset(&env.store, "with-system").await;
    let mut opts = options();
    opts.system_documents = SystemDocuments::Import;
    let report = env.import_into(&other, export.path(), &opts).await.unwrap();
    assert_eq!(report.documents.written, 2);
    assert!(report.system_documents.skipped.is_empty());
    assert_eq!(report.system_documents.projected.total, 2, "{report}");
    assert!(env.body_in(&other, "_.retention.x").await.is_some());
    assert!(env.body_in(&other, "_.groups.editors").await.is_none());
}

#[sqlx::test(migrations = false)]
async fn literal_cdn_urls_are_reported(pool: PgPoolOptions, connect: PgConnectOptions) {
    let env = env(pool, connect).await;
    let url = "https://cdn.example.test/images/abc/production/x-1x1.png";
    let docs = [
        json!({"_id": "linked", "_type": "t", "body": [{"href": url}]}),
        json!({"_id": "plain", "_type": "t"}),
    ];
    let export = Export::new(&docs.map(|d| d.to_string()));
    let mut opts = options();
    opts.literal_cdn_hosts = &["cdn.example.test"];
    let report = env.import(export.path(), &opts).await.unwrap();
    assert_eq!(report.literal_cdn_urls.total, 1);
    assert_eq!(report.literal_cdn_urls.first[0].to_string(), "linked");
    assert_eq!(
        env.body("linked").await.unwrap()["body"][0]["href"],
        url,
        "not rewritten"
    );
    assert_eq!(report.status, ImportStatus::Complete);
}

/// An exporter can receive an SVG after sanitization. Its file name keeps
/// the source ID while assets.json keys the fields by downloaded bytes.
#[sqlx::test(migrations = false)]
async fn rehash_restores_svg_metadata_by_downloaded_digest(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = env(pool, connect).await;
    let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="12" height="8"></svg>"#;
    let sha = sha1_of(svg);
    let name = format!("{}-12x8.svg", sha1_of(b"source artwork"));
    let doc = json!({"_id": "post", "_type": "post",
        "cover": {"_sanityAsset": format!("image@file://./images/{name}")}});
    let metadata = json!({"isOpaque":false,"palette":{"dominant":{"background":"#012345"}}});
    let fields = json!({
        format!("file-{sha}"): {"title":"unrelated file"},
        format!("image-{sha}"): {
            "title":"illustration", "altText":"blue square", "metadata":metadata,
            "originalFilename":"art.svg", "sha1hash":"untrusted", "size":1,
        },
    });
    let export = Export::new(&[doc.to_string()])
        .assets_json(&fields.to_string())
        .asset("images", &name, svg);
    let mut opts = options();
    opts.mismatched_assets = MismatchedAssets::Rehash;
    let report = env.import(export.path(), &opts).await.unwrap();
    assert_eq!(report.status, ImportStatus::Complete, "{report}");
    assert_eq!(report.assets.rehashed.total, 1);
    let id = format!("image-{sha}-12x8-svg");
    let post = env.body("post").await.unwrap();
    assert_eq!(post["cover"]["asset"]["_ref"], id);
    let asset = env.body(&id).await.unwrap();
    assert_eq!(asset["sha1hash"], sha);
    assert_eq!(asset["size"], svg.len());
    assert_eq!(asset["title"], "illustration");
    assert_eq!(asset["originalFilename"], "art.svg");
    assert_eq!(asset["altText"], "blue square");
    assert_eq!(asset["metadata"], metadata);
}
