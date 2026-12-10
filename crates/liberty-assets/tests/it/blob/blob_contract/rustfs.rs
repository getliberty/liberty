//! A throw-away bucket on the dev `RustFS`, one per test, created and
//! deleted with signed S3 requests (`object_store` has no bucket API).
//! Each bucket has a fresh name (a v7 UUID), so tests, runs and worktrees
//! sharing the dev `RustFS` never see each other's objects. A test that
//! panics before [`Bucket::delete`] still removes its bucket: [`Drop`]
//! aborts its unfinished uploads, deletes its keys and then the bucket.
//!
//! The endpoint and key come from `LIBERTY_S3_*`, which cargo sets from
//! `.cargo/config.toml` (a checked copy of `deploy/dev/devenv.toml`) and
//! `cargo xtask env` prints; an exported value wins.

use std::time::{Duration, SystemTime};

use bytes::Bytes;
use http::{Method, Request, StatusCode};
use http_body_util::BodyExt as _;
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::TokioExecutor;
use object_store::aws::{AwsAuthorizer, AwsCredential};
use object_store::client::HttpRequestBody;
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};

/// The region `RustFS` signs with by default.
const REGION: &str = "us-east-1";

/// What to do when the dev `RustFS` is missing or down.
const START: &str = "start the dev services with `cargo xtask setup --services`";

/// Attempts of one bucket request answered 503 (S3's "slow down, retry",
/// which `RustFS` sends while busy creating buckets), 50 ms apart and
/// doubling: about 6 s in all, the client policy every S3 SDK applies.
const BUSY_ATTEMPTS: u32 = 8;

fn env(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|error| {
        panic!(
            "{name}: {error}. cargo sets it from .cargo/config.toml; an empty or \
             unset value means the test was not run by cargo. Export the dev values \
             with `eval \"$(cargo xtask env)\"`, and {START}"
        )
    })
}

/// One bucket, deleted by [`Bucket::delete`] or, after a panic, by `Drop`.
pub(super) struct Bucket {
    endpoint: String,
    name: String,
    credential: AwsCredential,
    deleted: bool,
}

impl Bucket {
    pub(super) async fn create() -> Self {
        let mut bucket = Self {
            endpoint: env("LIBERTY_S3_ENDPOINT"),
            name: format!("liberty-test-{}", uuid::Uuid::now_v7().simple()),
            credential: AwsCredential {
                key_id: env("LIBERTY_S3_ACCESS_KEY"),
                secret_key: env("LIBERTY_S3_SECRET_KEY"),
                token: None,
            },
            deleted: false,
        };
        let failure = match bucket.send(Method::PUT, "", "").await {
            Ok((StatusCode::OK, _)) => return bucket,
            Ok((status, body)) => format!("{status} {}", String::from_utf8_lossy(&body)),
            Err(error) => error,
        };
        // Not created: nothing for `Drop` to remove.
        bucket.deleted = true;
        panic!("creating test bucket {}: {failure}", bucket.name);
    }

    /// The blob store URL of this bucket (credentials come from the same
    /// `LIBERTY_S3_*` variables).
    pub(super) fn url(&self) -> String {
        format!(
            "s3://{}?endpoint={}&allow_http=true&region={REGION}",
            self.name, self.endpoint
        )
    }

    /// A bucket name nobody created.
    pub(super) fn missing_url() -> String {
        format!(
            "s3://liberty-test-missing-{}?endpoint={}&allow_http=true&region={REGION}",
            uuid::Uuid::now_v7().simple(),
            env("LIBERTY_S3_ENDPOINT")
        )
    }

    /// How many multipart uploads of this bucket are started and neither
    /// completed nor aborted.
    pub(super) async fn incomplete_uploads(&self) -> usize {
        let listing = self.listing("?uploads").await;
        tags(&listing, "UploadId").count()
    }

    /// When the store stamped `key` (its own clock), from the listing.
    /// Panics when the listing lacks `key`: the store acknowledged a write
    /// it does not list.
    pub(super) async fn last_modified(&self, key: &str) -> SystemTime {
        let prefix = utf8_percent_encode(key, NON_ALPHANUMERIC);
        let listing = self.listing(&format!("?list-type=2&prefix={prefix}")).await;
        let stamp = tags(&listing, "LastModified")
            .next()
            .unwrap_or_else(|| panic!("{}: the listing lacks {key}: {listing}", self.name));
        time::OffsetDateTime::parse(stamp, &time::format_description::well_known::Rfc3339)
            .unwrap_or_else(|error| panic!("LastModified {stamp:?}: {error}"))
            .into()
    }

    /// Deletes the (empty) bucket: a key left behind fails the test.
    pub(super) async fn delete(mut self) {
        self.expect(Method::DELETE, "", StatusCode::NO_CONTENT)
            .await;
        self.deleted = true;
    }

    async fn listing(&self, query: &str) -> String {
        let (status, listing) = self
            .send(Method::GET, "", query)
            .await
            .unwrap_or_else(|error| panic!("{error}"));
        let listing = String::from_utf8_lossy(&listing).into_owned();
        assert_eq!(status, StatusCode::OK, "GET {query}: {listing}");
        listing
    }

    async fn expect(&self, method: Method, query: &str, expected: StatusCode) {
        let (status, body) = self
            .send(method.clone(), "", query)
            .await
            .unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(status, expected, "{method} {}: {body:?}", self.name);
    }

    /// One signed request to `/<bucket>/<key><query>`, sent again while
    /// the store answers 503 ([`BUSY_ATTEMPTS`]).
    async fn send(
        &self,
        method: Method,
        key: &str,
        query: &str,
    ) -> Result<(StatusCode, Bytes), String> {
        let mut pause = Duration::from_millis(50);
        for _ in 1..BUSY_ATTEMPTS {
            let answer = self.send_once(method.clone(), key, query).await?;
            if answer.0 != StatusCode::SERVICE_UNAVAILABLE {
                return Ok(answer);
            }
            tokio::time::sleep(pause).await;
            pause *= 2;
        }
        self.send_once(method, key, query).await
    }

    async fn send_once(
        &self,
        method: Method,
        key: &str,
        query: &str,
    ) -> Result<(StatusCode, Bytes), String> {
        let uri = format!("{}/{}/{key}{query}", self.endpoint, self.name);
        let mut request = Request::builder()
            .method(method.clone())
            .uri(&uri)
            .body(HttpRequestBody::empty())
            .map_err(|error| format!("{method} {uri}: {error}"))?;
        AwsAuthorizer::new(&self.credential, "s3", REGION)
            .try_authorize(&mut request, None)
            .map_err(|error| format!("signing {method} {uri}: {error}"))?;
        let client: Client<HttpConnector, HttpRequestBody> =
            Client::builder(TokioExecutor::new()).build_http();
        let response = client.request(request).await.map_err(|error| {
            format!("{method} {uri}: the dev RustFS is not reachable ({error}); {START}")
        })?;
        let status = response.status();
        let body = response
            .into_body()
            .collect()
            .await
            .map_err(|error| format!("{method} {uri}: reading the answer: {error}"))?
            .to_bytes();
        Ok((status, body))
    }

    /// Aborts every unfinished upload, deletes every key (one listing page
    /// of up to 1000 is plenty for one test), then the bucket.
    async fn remove_after_panic(&self) -> Result<(), String> {
        let uploads = self.checked_listing("?uploads").await?;
        for (key, upload) in tags(&uploads, "Key").zip(tags(&uploads, "UploadId")) {
            self.send(Method::DELETE, key, &format!("?uploadId={upload}"))
                .await?;
        }
        let objects = self.checked_listing("?list-type=2").await?;
        for key in tags(&objects, "Key") {
            self.send(Method::DELETE, key, "").await?;
        }
        let (status, body) = self.send(Method::DELETE, "", "").await?;
        if status == StatusCode::NO_CONTENT {
            Ok(())
        } else {
            Err(format!("deleting {}: {status} {body:?}", self.name))
        }
    }

    async fn checked_listing(&self, query: &str) -> Result<String, String> {
        let (status, listing) = self.send(Method::GET, "", query).await?;
        if status == StatusCode::OK {
            Ok(String::from_utf8_lossy(&listing).into_owned())
        } else {
            Err(format!("listing {}{query}: {status}", self.name))
        }
    }
}

/// The text of every `<tag>…</tag>` in `xml`, in order (the S3 listings
/// carry plain keys and ids, no nested tags of the same name).
fn tags<'a>(xml: &'a str, tag: &str) -> std::vec::IntoIter<&'a str> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    xml.split(open.as_str())
        .skip(1)
        .filter_map(|rest| rest.split_once(close.as_str()).map(|(text, _)| text))
        .collect::<Vec<_>>()
        .into_iter()
}

impl Drop for Bucket {
    fn drop(&mut self) {
        if self.deleted {
            return;
        }
        // The test failed before its cleanup: remove the bucket on a
        // runtime of its own (the test's may be shutting down).
        let bucket = Self {
            endpoint: self.endpoint.clone(),
            name: self.name.clone(),
            credential: AwsCredential {
                key_id: self.credential.key_id.clone(),
                secret_key: self.credential.secret_key.clone(),
                token: self.credential.token.clone(),
            },
            deleted: true,
        };
        let outcome = std::thread::spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|error| format!("cleanup runtime: {error}"))?
                .block_on(bucket.remove_after_panic())
        })
        .join();
        let failure = match outcome {
            Ok(Ok(())) => return,
            Ok(Err(error)) => error,
            Err(panic) => format!("the cleanup thread panicked: {panic:?}"),
        };
        #[expect(
            clippy::print_stderr,
            reason = "a leaked test bucket must be visible; Drop cannot return the error"
        )]
        {
            eprintln!("test bucket {} was not removed: {failure}", self.name);
        }
    }
}
