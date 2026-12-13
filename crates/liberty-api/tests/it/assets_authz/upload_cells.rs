//! Every cell of the upload authz matrix (`upload_table`) and deduplicated
//! re-upload authorization (M4 Task A14; human review: authz).

use std::sync::Arc;

use liberty_auth::{AnyOf, SessionAuthenticator, TokenAuthenticator};
use liberty_core::{AclMode, AuthLimits, DatasetScope};
use liberty_testkit::TestResponse;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::table::Route;
use super::upload_table::{UploadAnswer, UploadDataset, UploadPrincipal, upload_rules};
use crate::cdn::fixture::{Cdn, Setup, png};
use crate::data::lake::{HOST, dataset_in, issue, store};
use crate::grants_write::fixture::{create_role, session_for};

pub(super) struct UploadCreds {
    pub(super) viewer: String,
    pub(super) contributor: String,
    pub(super) image_only: String,
    pub(super) editor: String,
    pub(super) admin: String,
    pub(super) p2_admin: String,
}

impl UploadCreds {
    async fn seed(cdn: &Cdn) -> Self {
        let p2_scope = DatasetScope {
            project: "p2".parse().unwrap(),
            dataset: "d1".parse().unwrap(),
        };
        dataset_in(&cdn.store, &p2_scope, AclMode::Public).await;
        create_role(
            &cdn.store,
            "image-only",
            "Image Only",
            r#"[{"filter":"_type == \"sanity.imageAsset\"","permissions":["read","create"]}]"#,
        )
        .await;
        Self {
            viewer: issue(&cdn.store, "p1", "viewer").await,
            contributor: session_for(&cdn.store, "u-contrib", "contributor").await,
            image_only: session_for(&cdn.store, "u-img-only", "image-only").await,
            editor: issue(&cdn.store, "p1", "editor").await,
            admin: issue(&cdn.store, "p1", "administrator").await,
            p2_admin: issue(&cdn.store, "p2", "administrator").await,
        }
    }

    fn auth_for(&self, principal: UploadPrincipal) -> (Option<(&'static str, String)>, String) {
        let bearer = |tok: &str| {
            (
                Some(("authorization", format!("Bearer {tok}"))),
                String::new(),
            )
        };
        match principal {
            UploadPrincipal::Anonymous => (None, String::new()),
            UploadPrincipal::Viewer => bearer(&self.viewer),
            UploadPrincipal::Contributor => bearer(&self.contributor),
            UploadPrincipal::ImageAssetOnly => bearer(&self.image_only),
            UploadPrincipal::Editor => bearer(&self.editor),
            UploadPrincipal::Administrator => bearer(&self.admin),
            UploadPrincipal::OtherProject => bearer(&self.p2_admin),
            UploadPrincipal::MalformedHeader => (
                Some(("authorization", "Basic dmlld2VyOnNlY3JldA==".to_owned())),
                String::new(),
            ),
            UploadPrincipal::UnknownBearer => bearer("unknown-token"),
            UploadPrincipal::SessionCookie => (
                Some(("cookie", format!("sanitySession={}", self.editor))),
                String::new(),
            ),
            UploadPrincipal::QueryToken => (None, format!("?token={}", self.editor)),
        }
    }
}

pub(super) async fn upload_matrix_server(
    pool: PgPoolOptions,
    connect: &PgConnectOptions,
) -> (Cdn, UploadCreds) {
    let store = store(pool, connect, &[]).await;
    let sessions = SessionAuthenticator::new(store.clone(), &AuthLimits::DEFAULT);
    let tokens = TokenAuthenticator::new(store.catalog().clone(), &AuthLimits::DEFAULT);
    let setup = Setup {
        auth: Arc::new(AnyOf::new(sessions, tokens)),
        ..Setup::default()
    };
    let cdn = Cdn::with(store, setup).await;
    super::cells::seed_private(&cdn.store).await;
    let creds = UploadCreds::seed(&cdn).await;
    (cdn, creds)
}

pub(super) fn upload_path(route: Route, dataset: &str, query: &str) -> String {
    let kind = match route {
        Route::Image => "images",
        Route::File => "files",
    };
    format!("/v2021-06-07/assets/{kind}/{dataset}{query}")
}

fn payload_for(route: Route, nonce: u32) -> (&'static str, Vec<u8>) {
    match route {
        Route::Image => ("image/png", png(4 + (nonce % 9), 4 + ((nonce / 9) % 9))),
        Route::File => ("text/plain", format!("upload-authz-{nonce}").into_bytes()),
    }
}

fn mismatch(response: &TestResponse, route: Route, answer: UploadAnswer) -> Option<String> {
    let status = response.status.as_u16();
    let json: Option<serde_json::Value> = serde_json::from_slice(&response.body).ok();
    let expected_type = match route {
        Route::Image => "sanity.imageAsset",
        Route::File => "sanity.fileAsset",
    };
    let ok = match answer {
        UploadAnswer::Accepted => {
            status == 200
                && json.as_ref().and_then(|v| v["document"]["_type"].as_str())
                    == Some(expected_type)
        }
        UploadAnswer::SessionNotFound => {
            status == 401
                && json.as_ref().and_then(|v| v["errorCode"].as_str()) == Some("SIO-401-ANF")
        }
        UploadAnswer::MalformedAuthorization => {
            status == 400
                && json.as_ref().and_then(|v| v["message"].as_str())
                    == Some("Invalid authorization header - please double-check token")
        }
        UploadAnswer::Forbidden => {
            status == 403
                && json.as_ref().and_then(|v| v["error"]["type"].as_str())
                    == Some("insufficientPermissionsError")
        }
        UploadAnswer::DatasetNotFound => {
            status == 404
                && json.as_ref().and_then(|v| v["error"].as_str()) == Some("Dataset not found")
        }
    };
    (!ok).then(|| {
        let body = String::from_utf8_lossy(&response.body);
        format!("expected {answer:?}, got {status} {body:.160}")
    })
}

async fn send_as(
    cdn: &Cdn,
    creds: &UploadCreds,
    principal: UploadPrincipal,
    route: Route,
    dataset: &str,
    mime: &str,
    body: &[u8],
) -> TestResponse {
    let (auth, query) = creds.auth_for(principal);
    let mut headers = Vec::with_capacity(2);
    if let Some((k, ref v)) = auth {
        headers.push((k, v.as_str()));
    }
    headers.push(("content-type", mime));
    let target = upload_path(route, dataset, &query);
    cdn.server.send("POST", HOST, &target, &headers, body).await
}

#[sqlx::test]
async fn every_upload_cell_answers_as_its_rule_says(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let (cdn, creds) = upload_matrix_server(pool, &connect).await;
    let mut failures = Vec::new();
    for (idx, rule) in upload_rules().into_iter().enumerate() {
        let (mime, body) = payload_for(rule.route, u32::try_from(idx).unwrap());
        let response = send_as(
            &cdn,
            &creds,
            rule.principal,
            rule.route,
            rule.dataset.name(),
            mime,
            &body,
        )
        .await;
        if let Some(why) = mismatch(&response, rule.route, rule.answer) {
            failures.push(format!(
                "{:?} {:?} {:?} ({}): {why}",
                rule.principal, rule.dataset, rule.route, rule.source
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[sqlx::test]
async fn deduplicated_reupload_enforces_create_grant_per_role(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let (cdn, creds) = upload_matrix_server(pool, &connect).await;
    let (image, file) = (png(11, 7), b"dedupe-authz-payload".to_vec());
    for ds in [
        UploadDataset::Public,
        UploadDataset::Private,
        UploadDataset::PrivateAssets,
    ] {
        for (route, mime, bytes) in [
            (Route::Image, "image/png", image.as_slice()),
            (Route::File, "text/plain", file.as_slice()),
        ] {
            let seed = send_as(
                &cdn,
                &creds,
                UploadPrincipal::Administrator,
                route,
                ds.name(),
                mime,
                bytes,
            )
            .await;
            assert_eq!(seed.status, 200, "{ds:?} {route:?}");
            let (orig_id, orig_rev) = (
                seed.json()["document"]["_id"].clone(),
                seed.json()["document"]["_rev"].clone(),
            );
            for principal in [
                UploadPrincipal::Viewer,
                UploadPrincipal::Contributor,
                UploadPrincipal::ImageAssetOnly,
                UploadPrincipal::Editor,
                UploadPrincipal::Administrator,
            ] {
                let expected_answer = super::upload_table::expected(principal, ds, route).answer;
                let resp = send_as(&cdn, &creds, principal, route, ds.name(), mime, bytes).await;
                assert_eq!(
                    mismatch(&resp, route, expected_answer),
                    None,
                    "dedupe {principal:?} {ds:?} {route:?}"
                );
                if expected_answer == UploadAnswer::Accepted {
                    let doc = &resp.json()["document"];
                    assert_eq!(doc["_id"], orig_id);
                    assert_eq!(doc["_rev"], orig_rev);
                }
            }
        }
    }
}
