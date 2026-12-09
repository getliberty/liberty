//! `s3://<bucket>?<option>=<value>&…`: the documented options, each at
//! most once, one spelling each.
//!
//! | Option | Goes to |
//! |---|---|
//! | `endpoint` (`http(s)://host:port`) | HTTPS, or direct loopback with `allow_http=true` |
//! | `region`, `virtual_hosted_style_request`, `checksum_algorithm`, `unsigned_payload`, `conditional_put`, `copy_if_not_exists`, `disable_tagging`, `server_side_encryption`, `sse_kms_key_id`, `sse_bucket_key_enabled` | the S3 builder, as `object_store` reads them |
//! | `allow_http` (`true`/`false`) | the client policy (its one home) |
//! | `proxy_url` (`http://host:port`) | the client policy: HTTPS tunnels through it |
//! | `ca_bundle` (absolute path of a PEM file) | the client policy: trusted besides the Mozilla roots |
//!
//! Anything else is refused by name, credentials with a pointer to
//! `LIBERTY_S3_*`; `user:password@` is refused in every URL.

use std::path::PathBuf;
use std::str::FromStr as _;

use ::object_store::aws::AmazonS3ConfigKey;

use crate::blob::BlobConfigError;
use crate::blob::object_store::Schemes;

/// Options handed to `AmazonS3Builder` unchanged (`object_store`'s names).
const BUILDER_OPTIONS: [&str; 10] = [
    "region",
    "virtual_hosted_style_request",
    "checksum_algorithm",
    "unsigned_payload",
    "conditional_put",
    "copy_if_not_exists",
    "disable_tagging",
    "server_side_encryption",
    "sse_kms_key_id",
    "sse_bucket_key_enabled",
];

/// Credential options in any spelling `object_store` reads: refused.
const CREDENTIAL_OPTIONS: [&str; 10] = [
    "access_key_id",
    "aws_access_key_id",
    "secret_access_key",
    "aws_secret_access_key",
    "session_token",
    "aws_session_token",
    "token",
    "aws_token",
    "sse_customer_key_base64",
    "aws_sse_customer_key_base64",
];

/// A parsed `s3://` URL.
#[derive(Debug, Clone)]
pub(super) struct S3Url {
    pub(super) bucket: String,
    /// The endpoint and the [`BUILDER_OPTIONS`] given.
    pub(super) builder: Vec<(AmazonS3ConfigKey, String)>,
    pub(super) schemes: Schemes,
    pub(super) proxy: Option<http::Uri>,
    pub(super) ca_bundle: Option<PathBuf>,
}

pub(super) fn parse(url: &url::Url) -> Result<S3Url, BlobConfigError> {
    let bucket = url
        .host_str()
        .filter(|bucket| !bucket.is_empty())
        .ok_or(BlobConfigError::S3BucketMissing)?;
    if !matches!(url.path(), "" | "/") {
        return Err(BlobConfigError::S3PathNotSupported);
    }
    let mut seen: Vec<String> = Vec::new();
    let mut parsed = S3Url {
        bucket: bucket.to_owned(),
        builder: Vec::new(),
        schemes: Schemes::HttpsOnly,
        proxy: None,
        ca_bundle: None,
    };
    let mut endpoint = None;
    for (name, value) in url.query_pairs() {
        if seen.iter().any(|earlier| *earlier == name) {
            return Err(BlobConfigError::DuplicateOption(name.into_owned()));
        }
        seen.push(name.clone().into_owned());
        match name.as_ref() {
            "endpoint" => endpoint = Some(option_url(&value, "endpoint")?),
            "allow_http" => parsed.schemes = allow_http(&name, &value)?,
            "proxy_url" => parsed.proxy = Some(proxy(&value)?),
            "ca_bundle" => parsed.ca_bundle = Some(ca_bundle(&value)?),
            known if BUILDER_OPTIONS.contains(&known) => {
                parsed
                    .builder
                    .push((builder_key(known)?, value.into_owned()));
            }
            credential if CREDENTIAL_OPTIONS.contains(&credential) => {
                return Err(BlobConfigError::CredentialInUrl(name.into_owned()));
            }
            _ => {
                return Err(BlobConfigError::UnknownOption {
                    option: name.into_owned(),
                    scheme: "s3",
                });
            }
        }
    }
    if let Some(endpoint) = endpoint {
        parsed.schemes = check_endpoint(&endpoint, &parsed)?;
        parsed
            .builder
            .push((builder_key("endpoint")?, endpoint.as_str().to_owned()));
    } else {
        parsed.schemes = Schemes::HttpsOnly;
    }
    Ok(parsed)
}

/// `ca_bundle`: an absolute path.
fn ca_bundle(value: &str) -> Result<PathBuf, BlobConfigError> {
    let path = PathBuf::from(value);
    if !path.is_absolute() {
        return Err(BlobConfigError::WrongScheme {
            field: "ca_bundle",
            expected: "absolute file path",
        });
    }
    Ok(path)
}

/// Keep the test-store exception bound to a literal local address. DNS,
/// virtual hosts and proxy tunnels could all change the actual destination.
fn check_endpoint(endpoint: &url::Url, parsed: &S3Url) -> Result<Schemes, BlobConfigError> {
    match endpoint.scheme() {
        "https" => Ok(Schemes::HttpsOnly),
        "http" => {
            let local = match endpoint.host() {
                Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
                Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
                _ => false,
            };
            let virtual_host = builder_key("virtual_hosted_style_request")?;
            let rewrites = parsed
                .builder
                .iter()
                .any(|(key, value)| *key == virtual_host && value != "false");
            if parsed.schemes == Schemes::AllowHttp && local && parsed.proxy.is_none() && !rewrites
            {
                Ok(Schemes::AllowHttp)
            } else {
                Err(BlobConfigError::HttpNotAllowed { field: "endpoint" })
            }
        }
        _ => Err(BlobConfigError::WrongScheme {
            field: "endpoint",
            expected: "https:// or direct loopback http://",
        }),
    }
}

/// A URL-valued option, refused with user info.
fn option_url(value: &str, field: &'static str) -> Result<url::Url, BlobConfigError> {
    let url = url::Url::parse(value).map_err(|source| BlobConfigError::Url { field, source })?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err(BlobConfigError::UserinfoInUrl { field });
    }
    Ok(url)
}

/// `proxy_url`: an `http://` proxy that HTTPS requests tunnel through
/// (`CONNECT`), so plain HTTP to the proxy needs no `allow_http`.
fn proxy(value: &str) -> Result<http::Uri, BlobConfigError> {
    let field = "proxy_url";
    let url = option_url(value, field)?;
    if url.scheme() != "http" {
        return Err(BlobConfigError::WrongScheme {
            field,
            expected: "http://",
        });
    }
    http::Uri::try_from(url.as_str()).map_err(|error| BlobConfigError::Backend(Box::new(error)))
}

fn allow_http(name: &str, value: &str) -> Result<Schemes, BlobConfigError> {
    match value {
        "true" => Ok(Schemes::AllowHttp),
        "false" => Ok(Schemes::HttpsOnly),
        _ => Err(BlobConfigError::NotABoolean(name.to_owned())),
    }
}

/// The builder key of one of our documented names.
fn builder_key(name: &str) -> Result<AmazonS3ConfigKey, BlobConfigError> {
    AmazonS3ConfigKey::from_str(name).map_err(|error| BlobConfigError::Backend(Box::new(error)))
}

#[cfg(test)]
mod tests {
    use super::{BUILDER_OPTIONS, builder_key};

    #[test]
    fn every_documented_builder_option_is_an_object_store_key() {
        for name in BUILDER_OPTIONS.into_iter().chain(["endpoint"]) {
            builder_key(name).expect(name);
        }
    }
}
