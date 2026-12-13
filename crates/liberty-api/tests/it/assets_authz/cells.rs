//! Every cell of the matrix, requested over HTTP and checked against its
//! rule (all mismatches are reported together), and the CORS preflight on
//! each kind of dataset.

use std::sync::Arc;

use liberty_core::AclMode;
use liberty_store::AssetAccess;
use liberty_testkit::TestResponse;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::table::{Answer, Dataset, Host, Method, RULES, Route, TOKENS};
use crate::cdn::fixture::{Cdn, Seeded, Setup, dataset, header, png, scope};
use crate::data::lake::{TestTokens, store};

/// What does not match `answer` in `response` to a `method` request for
/// `asset`. A `HEAD` answers with the status and headers of a `GET` and
/// no body; a refusal is never cacheable by shared caches.
fn mismatch(
    response: &TestResponse,
    method: Method,
    answer: Answer,
    asset: &Seeded,
) -> Option<String> {
    let status = response.status.as_u16();
    let cache =
        |wanted: &str| header(response, "cache-control").is_some_and(|v| v.contains(wanted));
    let head = method == Method::Head;
    let body = |bytes: &[u8]| {
        if head {
            response.body.is_empty()
        } else {
            response.body == bytes
        }
    };
    let length = asset.bytes.len().to_string();
    let served =
        status == 200 && body(&asset.bytes) && header(response, "content-length") == Some(&length);
    let found = match answer {
        Answer::PublicAsset => served && cache("public"),
        Answer::PrivateAsset => served && cache("private") && !cache("public"),
        Answer::SessionNotFound => {
            let code = head || error_field(response, "errorCode") == Some("SIO-401-ANF".into());
            status == 401 && code && !cache("public")
        }
        Answer::MalformedAuthorization => {
            let message = "Invalid authorization header - please double-check token";
            let text = head || error_field(response, "message") == Some(message.into());
            status == 400 && text && !cache("public")
        }
    };
    (!found).then(|| {
        let body = String::from_utf8_lossy(&response.body);
        format!("expected {answer:?}, got {status} {body:.120}")
    })
}

/// A string field of a JSON error body.
fn error_field(response: &TestResponse, field: &str) -> Option<String> {
    let json: serde_json::Value = serde_json::from_slice(&response.body).ok()?;
    json.get(field)?.as_str().map(str::to_owned)
}

/// The path of `asset` on `route` in `set`.
fn path(route: Route, set: Dataset, asset: &Seeded) -> String {
    let family = match route {
        Route::Image => "images",
        Route::File => "files",
    };
    format!("/{family}/p1/{}/{}", set.name(), asset.file)
}

/// The matrix server: `d1`, and the private and private-asset datasets.
pub(super) async fn matrix(pool: PgPoolOptions, connect: &PgConnectOptions) -> Cdn {
    let setup = Setup {
        auth: Arc::new(TestTokens(TOKENS)),
        ..Setup::default()
    };
    let cdn = Cdn::with(store(pool, connect, &[]).await, setup).await;
    seed_private(&cdn.store).await;
    cdn
}

pub(super) async fn seed_private(store: &liberty_store::Store) {
    dataset(store, Dataset::Private.name(), AclMode::Private).await;
    dataset(store, Dataset::PrivateAssets.name(), AclMode::Private).await;
    let vault = scope(Dataset::PrivateAssets.name());
    let catalog = store.catalog();
    catalog
        .set_asset_access(&vault, AssetAccess::Private)
        .await
        .unwrap();
}

#[sqlx::test]
async fn every_cell_answers_as_its_rule_says(pool: PgPoolOptions, connect: PgConnectOptions) {
    let cdn = matrix(pool, &connect).await;
    let mut failures = Vec::new();
    for set in Dataset::ALL {
        let image = cdn.image(set.name(), png(8, 6)).await;
        let file = cdn.file(set.name(), b"matrix".to_vec()).await;
        let cells = RULES.iter().filter(|r| r.dataset == set).flat_map(|rule| {
            [(Route::Image, &image), (Route::File, &file)]
                .into_iter()
                .flat_map(move |(route, asset)| {
                    [Host::Api, Host::Cdn].into_iter().flat_map(move |host| {
                        [Method::Get, Method::Head].map(|method| (rule, route, asset, host, method))
                    })
                })
        });
        for (rule, route, asset, host, method) in cells {
            let (headers, query) = rule.principal.sends();
            let target = format!("{}{query}", path(route, set, asset));
            let response = cdn
                .server
                .request(method.name(), host.name(), &target, headers)
                .await;
            if let Some(why) = mismatch(&response, method, rule.answer, asset) {
                let cell = format!("{:?} {set:?} {route:?} {host:?} {method:?}", rule.principal);
                failures.push(format!("{cell} ({}): {why}", rule.source));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A CORS preflight never answers with an asset or its headers, on any
/// kind of dataset or host.
#[sqlx::test]
async fn a_preflight_carries_no_asset(pool: PgPoolOptions, connect: PgConnectOptions) {
    let cdn = matrix(pool, &connect).await;
    let preflight = [
        ("origin", "https://elsewhere.example"),
        ("access-control-request-method", "GET"),
        ("access-control-request-headers", "authorization"),
    ];
    for set in Dataset::ALL {
        let image = cdn.image(set.name(), png(8, 6)).await;
        let target = path(Route::Image, set, &image);
        for host in [Host::Api, Host::Cdn] {
            let response = cdn
                .server
                .request("OPTIONS", host.name(), &target, &preflight)
                .await;
            let what = format!("{set:?} {host:?}: {}", response.status);
            assert_ne!(response.body.as_ref(), image.bytes.as_slice(), "{what}");
            for name in [
                "etag",
                "accept-ranges",
                "content-disposition",
                "cache-control",
            ] {
                assert_eq!(header(&response, name), None, "{what}: {name}");
            }
        }
    }
}

/// Only the session cache's clock moves. The transformed image must still be
/// warm when a different node revokes the Viewer's PostgreSQL session.
#[sqlx::test]
async fn private_assets_recheck_viewer_sessions_on_cold_and_warm_reads(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    use crate::grants_write::fixture::session_for;
    use liberty_auth::{SessionAuthenticator, SessionToken};
    use liberty_core::AuthLimits;
    use std::{sync::Mutex, time::Instant};

    let limits = AuthLimits::DEFAULT;
    let now = Arc::new(Mutex::new(Instant::now()));
    let clock = Arc::clone(&now);
    let store = store(pool, &connect, &[]).await;
    let sessions = SessionAuthenticator::new(store.clone(), &limits)
        .with_clock(move || *clock.lock().unwrap());
    let setup = Setup {
        auth: Arc::new(sessions),
        ..Setup::default()
    };
    let cdn = Cdn::with(store, setup).await;
    seed_private(&cdn.store).await;
    let token = session_for(&cdn.store, "viewer", "viewer").await;
    let bearer = format!("Bearer {token}");
    let auth = [("authorization", bearer.as_str())];
    let set = Dataset::PrivateAssets;
    let file = cdn.file(set.name(), b"private notes".to_vec()).await;
    let image = cdn.image(set.name(), png(8, 6)).await;
    let file_url = path(Route::File, set, &file);
    let transformed = format!("{}?w=4", path(Route::Image, set, &image));
    let urls = [file_url.as_str(), transformed.as_str()];
    assert_private_refusal(&cdn, urls, &[]).await;
    let cold = read_private(&cdn, urls, &auth).await;
    assert_eq!(cold[0].body.as_ref(), file.bytes);
    assert_ne!(cold[1].body.as_ref(), image.bytes);
    let before = cdn.assets.counters();
    let warm = read_private(&cdn, urls, &auth).await;
    for (response, original) in warm.iter().zip(&cold) {
        assert_eq!(response.body, original.body);
    }
    assert_eq!(
        cdn.assets.counters().cache.memory_hits,
        before.cache.memory_hits + 1
    );
    assert_private_refusal(&cdn, urls, &[]).await;

    let digest = SessionToken::new(&token).sha256();
    assert!(
        cdn.store
            .access()
            .sessions()
            .revoke_by_digest(&digest)
            .await
            .unwrap()
    );
    *now.lock().unwrap() += limits.token_cache_ttl;
    assert_private_refusal(&cdn, urls, &auth).await;
    let cold_transform = format!("{}?w=3", path(Route::Image, set, &image));
    assert_private_refusal(&cdn, [&cold_transform], &auth).await;
}

async fn read_private(cdn: &Cdn, urls: [&str; 2], auth: &[(&str, &str)]) -> [TestResponse; 2] {
    let get = |url| cdn.server.request("GET", Host::Cdn.name(), url, auth);
    let responses = [get(urls[0]).await, get(urls[1]).await];
    for response in &responses {
        assert_eq!(response.status, 200);
        assert!(!response.body.is_empty());
        let cache = header(response, "cache-control").unwrap();
        assert!(cache.contains("private") && cache.contains("no-cache"));
        assert!(!cache.contains("public"));
    }
    responses
}

async fn assert_private_refusal<const N: usize>(cdn: &Cdn, urls: [&str; N], auth: &[(&str, &str)]) {
    let before = cdn.assets.counters();
    for url in urls {
        let response = cdn.server.request("GET", Host::Cdn.name(), url, auth).await;
        assert_eq!(response.status, 401, "{url}");
        assert_eq!(header(&response, "etag"), None);
        assert_eq!(
            error_field(&response, "errorCode").as_deref(),
            Some("SIO-401-ANF")
        );
    }
    let after = cdn.assets.counters();
    assert_eq!(after.blob_reads, before.blob_reads);
    assert_eq!(after.cache.memory_hits, before.cache.memory_hits);
    assert_eq!(after.cache.renders, before.cache.renders);
}
