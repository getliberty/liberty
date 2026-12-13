//! Hash probing: blobs are shared, documents are not. Knowing a hash
//! another dataset or project stores gets the same 404 as an unknown hash,
//! at the same cost (one lookup, no blob read), so neither the answer nor
//! its timing class tells the two apart. On private assets, a caller
//! without access (anonymous, another project's token, a malformed
//! header) cannot tell a stored hash from an unknown one either.

use std::sync::Arc;

use liberty_core::{AclMode, DatasetScope};
use liberty_store::AssetAccess;
use liberty_testkit::TestResponse;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::cdn::fixture::{Cdn, Seeded, Setup, dataset, png, sanity_hosts, scope};
use crate::data::lake::{TestToken, TestTokens, dataset_in, store};

/// Status, body and headers but the per-request ones (`date`,
/// `x-request-id`): what a client can compare.
fn observable(response: &TestResponse) -> (u16, Vec<(String, String)>, Vec<u8>) {
    let mut headers: Vec<_> = response
        .headers
        .iter()
        .filter(|(name, _)| !matches!(name.as_str(), "date" | "x-request-id"))
        .map(|(name, value)| (name.to_string(), format!("{value:?}")))
        .collect();
    headers.sort();
    (response.status.as_u16(), headers, response.body.to_vec())
}

/// Project `p2` with a public dataset `d1` whose asset document names
/// `asset` (written as an editor of `p2` could), though `p2` never stored
/// its bytes.
async fn forged_in_other_project(cdn: &Cdn, asset: &Seeded) {
    let at = DatasetScope {
        project: "p2".parse().unwrap(),
        dataset: "d1".parse().unwrap(),
    };
    dataset_in(&cdn.store, &at, AclMode::Public).await;
    let body = format!(r#"{{"_id":"{}","_type":"sanity.imageAsset"}}"#, asset.id);
    cdn.document(&at, body).await;
}

#[sqlx::test]
async fn a_hash_stored_elsewhere_is_an_unknown_hash(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let cdn = Cdn::new(pool, &connect).await;
    dataset(&cdn.store, "d2", AclMode::Public).await;
    let image = cdn.image("d1", png(8, 6)).await;
    forged_in_other_project(&cdn, &image).await;
    let unknown = format!("{}-8x6.png", "ab".repeat(20));
    let cdn_host = sanity_hosts().cdn;
    let server = &cdn.server;
    let get = |path: String| async move { server.get(cdn_host, &path).await };
    let before = cdn.assets.counters();
    let baseline = observable(&get(format!("/images/p1/d1/{unknown}")).await);
    assert_eq!(baseline.0, 404);
    let probes = [
        format!("/images/p1/d2/{}", image.file),
        format!("/images/p2/d1/{}", image.file),
        format!("/images/p9/d1/{}", image.file),
        format!("/images/p1/nope/{}", image.file),
        // The image's hash under the file route: a file document is
        // another id, so the bytes are never served as a declared type.
        format!("/files/p1/d1/{}.png", image.id.split('-').nth(1).unwrap()),
    ];
    for path in &probes {
        assert_eq!(observable(&get(path.clone()).await), baseline, "{path}");
    }
    let after = cdn.assets.counters();
    assert_eq!(after.blob_reads, before.blob_reads, "no probe reads a blob");
    let lookups = u64::try_from(probes.len()).unwrap() + 1;
    assert_eq!(after.lookups - before.lookups, lookups, "one lookup each");
}

/// An editor of `p2`: valid, but not for `p1`.
const P2_EDITOR: &[TestToken] = &[TestToken {
    token: "p2-token",
    project: Some("p2"),
    user: "p2-editor",
}];

#[sqlx::test]
async fn probes_of_private_assets_learn_nothing(pool: PgPoolOptions, connect: PgConnectOptions) {
    let setup = Setup {
        auth: Arc::new(TestTokens(P2_EDITOR)),
        ..Setup::default()
    };
    let cdn = Cdn::with(store(pool, &connect, &[]).await, setup).await;
    let image = cdn.image("d1", png(8, 6)).await;
    let catalog = cdn.store.catalog();
    catalog
        .set_asset_access(&scope("d1"), AssetAccess::Private)
        .await
        .unwrap();
    let stored = format!("/images/p1/d1/{}", image.file);
    let unknown = format!("/images/p1/d1/{}-8x6.png", "ab".repeat(20));
    for (sent, status) in [
        (None, 401),
        (Some("Bearer p2-token"), 401),
        (Some("Basic dmlld2VyOg=="), 400),
    ] {
        let headers: Vec<_> = sent.map(|v| ("authorization", v)).into_iter().collect();
        let stored = cdn.get(&stored, &headers).await;
        assert_eq!(stored.status, status, "{sent:?}");
        let unknown = cdn.get(&unknown, &headers).await;
        assert_eq!(observable(&stored), observable(&unknown), "{sent:?}");
    }
    assert_eq!(cdn.assets.counters().blob_reads, 0);
}
