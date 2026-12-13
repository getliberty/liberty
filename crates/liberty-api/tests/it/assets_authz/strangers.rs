//! A stranger to the project (a session of a user who holds no role in it:
//! another project's member, owner decisions F6) reads its assets exactly
//! as an anonymous caller does (decision `2026-12-18-session-admission-fix`;
//! human review: auth): a private asset is 401 `SIO-401-ANF` and never
//! read, a public one is served.

use std::sync::Arc;

use liberty_auth::SessionAuthenticator;
use liberty_core::AuthLimits;
use liberty_store::NewProject;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::cells::seed_private;
use super::table::{Dataset, Host};
use crate::cdn::fixture::{Cdn, Setup, header, png};
use crate::data::lake::store;
use crate::grants_write::fixture::{session_for, session_in};

#[sqlx::test]
async fn a_stranger_gets_a_private_asset_as_anonymous(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect, &[]).await;
    let sessions = SessionAuthenticator::new(store.clone(), &AuthLimits::DEFAULT);
    let setup = Setup {
        auth: Arc::new(sessions),
        ..Setup::default()
    };
    let cdn = Cdn::with(store, setup).await;
    seed_private(&cdn.store).await;
    let p2 = NewProject::in_default_organization("p2".parse().unwrap(), "P2".to_owned());
    cdn.store.catalog().upsert_project(&p2).await.unwrap();
    let member = format!(
        "Bearer {}",
        session_for(&cdn.store, "viewer", "viewer").await
    );
    let stranger = session_in(&cdn.store, &p2.id, "p2-editor", "editor").await;
    let stranger = format!("Bearer {stranger}");

    let vault = Dataset::PrivateAssets.name();
    let file = cdn.file(vault, b"private notes".to_vec()).await;
    let image = cdn.image(vault, png(8, 6)).await;
    let public = cdn
        .file(Dataset::Public.name(), b"public notes".to_vec())
        .await;
    let private_urls = [
        format!("/files/p1/{vault}/{}", file.file),
        format!("/images/p1/{vault}/{}?w=4", image.file),
    ];
    let get = async |url: &str, bearer: &str| {
        let auth = [("authorization", bearer)];
        cdn.server
            .request("GET", Host::Cdn.name(), url, &auth)
            .await
    };
    for url in &private_urls {
        assert_eq!(get(url, &member).await.status, 200, "a member reads {url}");
    }
    let before = cdn.assets.counters();
    for url in &private_urls {
        let refused = get(url, &stranger).await;
        assert_eq!(refused.status, 401, "{url}");
        assert_eq!(header(&refused, "etag"), None, "{url}");
        let body: serde_json::Value = serde_json::from_slice(&refused.body).unwrap();
        assert_eq!(body["errorCode"], "SIO-401-ANF", "{url}");
    }
    let after = cdn.assets.counters();
    assert_eq!(after.blob_reads, before.blob_reads, "nothing read");
    assert_eq!(after.cache.memory_hits, before.cache.memory_hits);

    let served = get(&format!("/files/p1/d1/{}", public.file), &stranger).await;
    assert_eq!(served.status, 200);
    assert_eq!(served.body.as_ref(), public.bytes);
}
