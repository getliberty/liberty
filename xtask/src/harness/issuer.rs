//! Loopback Studio authorization inside the confined browser workflow.
//! Human review required for the fixed callback and TLS test boundary.

use std::{
    collections::HashMap,
    net::{Ipv4Addr, TcpListener},
};

use anyhow::{Context as _, ensure};
use http_body_util::Empty;
use hyper::{
    Method, Request, Response, StatusCode,
    body::Bytes,
    header::{CACHE_CONTROL, LOCATION, REFERRER_POLICY},
    service::service_fn,
};
use hyper_util::{
    rt::{TokioExecutor, TokioIo},
    server::conn::auto,
};
use liberty_api::{Transport, oidc_callback_path};
use liberty_auth::{LoginSecret, OidcProvider, TestIssuer};
use liberty_core::UserId;
use liberty_store::{ExternalIdentity, Store};
use url::{Url, form_urlencoded};

use crate::intercept::{INTERCEPT_SUFFIXES, TestCa};

/// A linked account in a disposable database, optionally also using a password.
pub(crate) struct BrowserLogin {
    pub(crate) password: Option<LoginSecret>,
    listener: TcpListener,
    callback: Url,
}

impl BrowserLogin {
    /// Reserve the ephemeral issuer before the in-process API is configured.
    pub(crate) fn new(password: Option<LoginSecret>) -> anyhow::Result<Self> {
        let listener =
            TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).context("binding Studio issuer")?;
        listener.set_nonblocking(true)?;
        // The pinned dev/studio-e2e-testing/sanity.config.ts uses the
        // staging API. The wire host table lists that suffix first.
        let host = INTERCEPT_SUFFIXES
            .first()
            .context("missing intercepted API host")?;
        let callback = Url::parse(&format!("https://{host}{}", oidc_callback_path()))?;
        Ok(Self {
            password,
            listener,
            callback,
        })
    }

    pub(super) async fn provider(
        &self,
        store: &Store,
        user: &UserId,
    ) -> anyhow::Result<OidcProvider> {
        let issuer = format!("https://{}", self.listener.local_addr()?);
        let identity = ExternalIdentity::new(&issuer, user.as_str())?;
        store
            .access()
            .users()
            .link_identity(user, &identity)
            .await
            .context("linking the Studio viewer to the local issuer")?;
        Ok(TestIssuer::studio(
            &issuer,
            self.callback.as_str(),
            user.as_str(),
        )?)
    }

    /// Drive one browser navigation. Always let the process runner reap the
    /// Playwright tree, including on an issuer error or interrupted run.
    pub(crate) async fn during<T>(
        &self,
        ca: &TestCa,
        run: impl Future<Output = anyhow::Result<T>>,
    ) -> anyhow::Result<T> {
        let Transport::Tls(acceptor) = ca.loopback_transport()? else {
            anyhow::bail!("the local Studio issuer requires TLS")
        };
        let listener = tokio::net::TcpListener::from_std(self.listener.try_clone()?)?;
        let serve = async {
            let (socket, _) = listener
                .accept()
                .await
                .context("accepting Studio authorization")?;
            let tls = acceptor
                .accept(socket)
                .await
                .context("Studio issuer TLS handshake")?;
            let service =
                service_fn(|request| std::future::ready(authorize_reply(&request, &self.callback)));
            auto::Builder::new(TokioExecutor::new())
                .serve_connection(TokioIo::new(tls), service)
                .await
                .map_err(anyhow::Error::from_boxed)
                .context("serving the Studio authorization redirect")
        };
        tokio::pin!(run);
        tokio::select! {
            result = &mut run => result,
            served = serve => {
                let result = run.await;
                served?;
                result
            }
        }
    }
}

/// The browser carries the nonce back as an opaque code. Never use a
/// request-supplied return address or include query values in diagnostics.
fn authorize_reply<B>(
    request: &Request<B>,
    callback: &Url,
) -> anyhow::Result<Response<Empty<Bytes>>> {
    ensure!(
        request.method() == Method::GET && request.uri().path() == "/authorize",
        "expected an authorization request"
    );
    let query = request
        .uri()
        .query()
        .context("missing authorization query")?;
    let mut fields = HashMap::new();
    for (name, value) in form_urlencoded::parse(query.as_bytes()) {
        ensure!(
            fields.insert(name, value).is_none(),
            "duplicate authorization field"
        );
    }
    let field = |key: &str| {
        fields
            .get(key)
            .filter(|v| !v.is_empty())
            .context("missing authorization field")
    };
    ensure!(
        field("redirect_uri")? == callback.as_str()
            && field("response_type")? == "code"
            && field("scope")? == "openid"
            && field("code_challenge_method")? == "S256",
        "unexpected authorization parameters"
    );
    field("code_challenge")?;
    let mut location = callback.clone();
    location
        .query_pairs_mut()
        .append_pair("state", field("state")?)
        .append_pair("code", field("nonce")?);
    Ok(Response::builder()
        .status(StatusCode::SEE_OTHER)
        .header(LOCATION, location.as_str())
        .header(CACHE_CONTROL, "no-store")
        .header(REFERRER_POLICY, "no-referrer")
        .body(Empty::new())?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use url::form_urlencoded::Serializer;

    fn authorize(callback: &str) -> Request<()> {
        let query = Serializer::new(String::new())
            .append_pair("response_type", "code")
            .append_pair("scope", "openid")
            .append_pair("code_challenge_method", "S256")
            .append_pair("code_challenge", "challenge")
            .append_pair("state", "opaque+value")
            .append_pair("nonce", "opaque/value")
            .append_pair("redirect_uri", callback)
            .finish();
        Request::get(format!("/authorize?{query}"))
            .body(())
            .unwrap()
    }

    #[test]
    fn loopback_authorization_only_returns_to_the_registered_callback() {
        let fixed = Url::parse("https://callback.invalid/complete").unwrap();
        let response = authorize_reply(&authorize(fixed.as_str()), &fixed).unwrap();
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(
            response.headers()[LOCATION],
            "https://callback.invalid/complete?state=opaque%2Bvalue&code=opaque%2Fvalue"
        );
        assert_eq!(response.headers()[CACHE_CONTROL], "no-store");
        assert_eq!(response.headers()[REFERRER_POLICY], "no-referrer");
        assert!(authorize_reply(&authorize("https://other.invalid/complete"), &fixed).is_err());
    }

    #[test]
    fn incomplete_or_ambiguous_authorization_gets_no_redirect() {
        let fixed = Url::parse("https://callback.invalid/complete").unwrap();
        let request = authorize(fixed.as_str());
        for uri in [
            request.uri().to_string().replace("nonce=", "missing="),
            request.uri().to_string().replace("S256", "plain"),
            format!("{}&state=duplicate", request.uri()),
            request.uri().to_string().replace("/authorize", "/other"),
        ] {
            let invalid = Request::get(uri).body(()).unwrap();
            assert!(authorize_reply(&invalid, &fixed).is_err());
        }
    }
}
