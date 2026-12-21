//! Exercise the full browser exchange with an ephemeral local issuer.

use super::{
    ISSUER, Issuer,
    identity::{CLIENT, identity},
};
use crate::{LoginRedirect, OidcConfig, OidcError, OidcProvider};
use oauth2::{
    HttpRequest, HttpResponse,
    url::{Url, form_urlencoded},
};
use serde_json::json;
use std::{sync::Arc, time::Instant};

const CALLBACK: &str = "https://api.example/v1/auth/callback/oidc";
const TOKEN: &str = "https://issuer.example/token";
fn config(keys: &[u8]) -> OidcConfig<'_> {
    OidcConfig {
        issuer: ISSUER,
        client_id: CLIENT,
        client_secret: "test-client-secret",
        authorization_url: "https://issuer.example/authorize",
        token_url: TOKEN,
        callback_url: CALLBACK,
        jwks: keys,
    }
}

fn target() -> LoginRedirect {
    LoginRedirect::validate(
        "https://studio.example/desk",
        Some("dual"),
        None,
        |origin| origin.as_str() == "https://studio.example",
    )
    .unwrap()
}

fn param(url: &Url, key: &str) -> String {
    url.query_pairs()
        .find(|(k, _)| k == key)
        .unwrap()
        .1
        .into_owned()
}

fn token_reply(req: &HttpRequest, issuer: &Issuer, url: &Url) -> HttpResponse {
    assert_eq!(req.uri(), TOKEN);
    let params = form_urlencoded::parse(req.body()).collect::<std::collections::HashMap<_, _>>();
    assert_eq!(params["code"], "local-code");
    assert_eq!(params["redirect_uri"], CALLBACK);
    let verifier = oauth2::PkceCodeVerifier::new(params["code_verifier"].to_string());
    let challenge = oauth2::PkceCodeChallenge::from_code_verifier_sha256(&verifier);
    assert_eq!(challenge.as_str(), param(url, "code_challenge"));
    let mut claims = identity();
    claims["nonce"] = json!(param(url, "nonce"));
    let token = issuer.sign("JWT", &claims).unwrap();
    HttpResponse::new(
        serde_json::to_vec(
            &json!({"access_token":"unused","token_type":"Bearer","id_token":token}),
        )
        .unwrap(),
    )
}

#[tokio::test]
async fn browser_exchange_is_bound_once_to_pkce_nonce_project_and_return_target() {
    let issuer = Issuer::new("signing").unwrap();
    let keys = issuer.jwks();
    let authorization = Arc::new(std::sync::OnceLock::new());
    let observed = Arc::clone(&authorization);
    let provider = OidcProvider::new(
        &config(&keys),
        &liberty_core::AuthLimits::DEFAULT,
        move |req| {
            let response = token_reply(&req, &issuer, observed.get().unwrap());
            async move { Ok(response) }
        },
    )
    .unwrap();
    let now = Instant::now();
    let project: liberty_core::ProjectId = "project".parse().unwrap();
    let start = provider.start(project.clone(), target(), now).unwrap();
    let url = Url::parse(start.location()).unwrap();
    assert_eq!(param(&url, "scope"), "openid");
    assert_eq!(param(&url, "code_challenge_method"), "S256");
    assert_eq!(param(&url, "response_type"), "code");
    let state = param(&url, "state");
    authorization.set(url).unwrap();
    let complete = || provider.complete(&state, start.binding(), Some("local-code".into()), now);
    let signed = complete().await.unwrap();
    assert_eq!(signed.project, project);
    assert_eq!(signed.redirect, target());
    assert!(matches!(complete().await, Err(OidcError::Denied)));
}

fn local_keys() -> Vec<u8> {
    let issuer = Issuer::new("signing").unwrap();
    issuer.jwks()
}

#[test]
fn rejects_ambiguous_endpoints_before_any_login() {
    let keys = local_keys();
    for invalid in [
        "http://issuer.example/login",
        "https://user@issuer.example/login",
        "https://:password@issuer.example/login",
        "https://issuer.example/#fragment",
        "https://issuer.example/?client_id=bad",
        " https://issuer.example/",
    ] {
        let config = OidcConfig {
            authorization_url: invalid,
            ..config(&keys)
        };
        assert!(
            OidcProvider::new(&config, &liberty_core::AuthLimits::DEFAULT, |_| {
                std::future::pending()
            })
            .is_err()
        );
    }
}

fn begin(provider: &OidcProvider, now: Instant) -> (String, crate::OidcStart) {
    let start = provider
        .start("project".parse().unwrap(), target(), now)
        .unwrap();
    let state = param(&Url::parse(start.location()).unwrap(), "state");
    (state, start)
}

#[test]
fn parallel_redirects_have_distinct_cookie_labels_independent_of_the_proof() {
    let keys = local_keys();
    let provider = OidcProvider::new(&config(&keys), &liberty_core::AuthLimits::DEFAULT, |_| {
        std::future::pending()
    })
    .unwrap();
    let now = Instant::now();
    let (state, first) = begin(&provider, now);
    let (_, second) = begin(&provider, now);
    assert_eq!(first.binding_tag(), crate::oidc_attempt_tag(&state));
    assert_ne!(first.binding_tag(), second.binding_tag());
    assert_ne!(first.binding_tag(), state);
    assert_ne!(first.binding_tag(), first.binding());
    assert_ne!(first.binding(), second.binding());
    assert!(!first.location().contains(first.binding()));
}

#[tokio::test]
async fn cancelled_misbound_and_expired_attempts_are_consumed_without_network() {
    let keys = local_keys();
    let provider = OidcProvider::new(&config(&keys), &liberty_core::AuthLimits::DEFAULT, |_| {
        std::future::ready(Err(OidcError::Unavailable))
    })
    .unwrap();
    let now = Instant::now();
    for (cancel, wrong, at) in [
        (true, false, now),
        (false, true, now),
        (false, false, now + provider.ttl()),
    ] {
        let (state, start) = begin(&provider, now);
        let binding = if wrong {
            "different-browser"
        } else {
            start.binding()
        };
        let code = (!cancel).then(|| "code".into());
        assert!(matches!(
            provider.complete(&state, binding, code, at).await,
            Err(OidcError::Denied)
        ));
        assert!(matches!(
            provider
                .complete(&state, start.binding(), Some("code".into()), at)
                .await,
            Err(OidcError::Denied)
        ));
    }
}

#[tokio::test]
async fn unavailable_provider_is_bounded_and_releases_capacity() {
    let keys = local_keys();
    let limits = liberty_core::AuthLimits {
        oidc_timeout: std::time::Duration::from_millis(10),
        oidc_exchanges: 1,
        ..liberty_core::AuthLimits::DEFAULT
    };
    let sent = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let calls = Arc::clone(&sent);
    let provider = OidcProvider::new(&config(&keys), &limits, move |_| {
        calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        std::future::pending()
    })
    .unwrap();
    let attempt = async || {
        let now = Instant::now();
        let (state, start) = begin(&provider, now);
        provider
            .complete(&state, start.binding(), Some("code".into()), now)
            .await
    };
    let (a, b) = tokio::join!(attempt(), attempt());
    for result in [a, b, attempt().await] {
        assert!(matches!(result, Err(OidcError::Unavailable)));
    }
    assert_eq!(sent.load(std::sync::atomic::Ordering::Relaxed), 2);
}

/// Starting sign-ins needs no credential, so a flood of them must never
/// end someone else's: a full table refuses the new one.
#[tokio::test]
async fn a_flood_of_sign_ins_never_evicts_one_in_progress() {
    let keys = local_keys();
    let provider = OidcProvider::new(&config(&keys), &liberty_core::AuthLimits::DEFAULT, |_| {
        std::future::ready(Err(OidcError::Unavailable))
    })
    .unwrap();
    let now = Instant::now();
    let (state, victim) = begin(&provider, now);
    let project: liberty_core::ProjectId = "project".parse().unwrap();
    let refused = (0..100_000)
        .find_map(|_| provider.start(project.clone(), target(), now).err())
        .expect("the table is bounded");
    assert_eq!(refused, OidcError::Unavailable);
    // Its code still reaches the provider, which is what answers here.
    let code = Some("code".into());
    assert_eq!(
        provider
            .complete(&state, victim.binding(), code, now)
            .await
            .err(),
        Some(OidcError::Unavailable)
    );
}
