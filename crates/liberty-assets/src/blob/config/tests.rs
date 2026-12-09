use super::BlobConfig;
use crate::blob::BlobConfigError;

fn refused(url: &str) -> BlobConfigError {
    BlobConfig::from_url(url).expect_err(url)
}

#[test]
fn every_credential_option_is_refused_with_a_pointer_to_the_environment() {
    for name in [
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
    ] {
        let error = refused(&format!("s3://bucket?{name}=x"));
        assert!(
            matches!(&error, BlobConfigError::CredentialInUrl(option) if option == name),
            "{name}: {error:?}"
        );
        assert!(
            error.to_string().contains("LIBERTY_S3_ACCESS_KEY"),
            "{error}"
        );
    }
}

#[test]
fn user_info_is_refused_in_every_url_and_names_the_field() {
    for (url, field) in [
        ("s3://key:secret@bucket", "LIBERTY_BLOB_URL"),
        ("memory://user:secret@host", "LIBERTY_BLOB_URL"),
        ("s3://b?endpoint=https://key:secret@s3.example", "endpoint"),
        ("s3://b?proxy_url=http://user:pw@proxy:3128", "proxy_url"),
    ] {
        let error = refused(url);
        assert!(
            matches!(error, BlobConfigError::UserinfoInUrl { field: named } if named == field),
            "{url}: {error:?}"
        );
        assert!(!error.to_string().contains("secret"), "{error}");
        assert!(!format!("{error:?}").contains("secret"), "{error:?}");
    }
}

#[test]
fn object_store_options_outside_the_documented_list_are_refused_by_name() {
    for option in [
        "nonsense",
        "aws_region",
        "timeout",
        "proxy_ca_certificate",
        "allow_invalid_certificates",
        "aws_allow_http",
    ] {
        let error = refused(&format!("s3://b?{option}=1"));
        assert!(
            matches!(&error, BlobConfigError::UnknownOption { option: named, scheme: "s3" } if named == option),
            "{option}: {error:?}"
        );
        assert!(error.to_string().contains(option), "{error}");
    }
}

#[test]
fn plain_http_needs_allow_http() {
    assert!(matches!(
        refused("s3://b?endpoint=http://127.0.0.1:9000"),
        BlobConfigError::HttpNotAllowed { field: "endpoint" }
    ));
    assert!(matches!(
        refused("s3://b?endpoint=http://127.0.0.1:9000&allow_http=false"),
        BlobConfigError::HttpNotAllowed { field: "endpoint" }
    ));
    BlobConfig::from_url("s3://b?endpoint=http://127.0.0.1:9000&allow_http=true").expect("allowed");
    BlobConfig::from_url("s3://b?allow_http=true&endpoint=http://127.0.0.1:9000")
        .expect("any order");
    BlobConfig::from_url("s3://b?endpoint=https://s3.example").expect("HTTPS");
    assert!(matches!(
        refused("s3://b?endpoint=ftp://s3.example"),
        BlobConfigError::WrongScheme {
            field: "endpoint",
            ..
        }
    ));
    assert!(matches!(
        refused("s3://b?proxy_url=https://proxy:3128"),
        BlobConfigError::WrongScheme {
            field: "proxy_url",
            ..
        }
    ));
    BlobConfig::from_url("s3://b?proxy_url=http://proxy:3128").expect("an HTTP proxy");
}

#[test]
fn plaintext_is_local_only_and_cannot_use_proxies_or_rewrite_the_host() {
    for endpoint in [
        "store",
        "store:80",
        "store:9000",
        "192.168.1.1",
        "[2001:db8::1]",
        "127.0.0.1:9000&proxy_url=http://proxy:3128",
        "127.0.0.1:9000&virtual_hosted_style_request=true",
    ] {
        let url = format!("s3://b?allow_http=true&endpoint=http://{endpoint}");
        assert!(
            matches!(refused(&url), BlobConfigError::HttpNotAllowed { .. }),
            "{url}"
        );
    }
    BlobConfig::from_url("s3://b?allow_http=true&endpoint=http://[::1]:9000")
        .expect("local IPv6 test store");
    BlobConfig::from_url("s3://b?proxy_url=http://proxy:3128&endpoint=https://store")
        .expect("HTTPS defaults to 443, which the tunnel uses");
}

#[test]
fn urls_are_parsed_strictly() {
    assert!(matches!(
        refused("gs://bucket"),
        BlobConfigError::UnsupportedScheme(_)
    ));
    assert!(matches!(
        refused("https://example.com/x"),
        BlobConfigError::UnsupportedScheme(_)
    ));
    assert!(matches!(
        refused("s3://bucket/prefix"),
        BlobConfigError::S3PathNotSupported
    ));
    assert!(matches!(
        refused("s3://b?region=a&region=b"),
        BlobConfigError::DuplicateOption(_)
    ));
    assert!(matches!(
        refused("s3://b?allow_http=yes"),
        BlobConfigError::NotABoolean(_)
    ));
    assert!(matches!(
        refused("s3://b?ca_bundle=relative.pem"),
        BlobConfigError::WrongScheme {
            field: "ca_bundle",
            ..
        }
    ));
    assert!(matches!(
        refused("memory://?x=1"),
        BlobConfigError::UnknownOption {
            scheme: "memory",
            ..
        }
    ));
    assert!(matches!(
        refused("memory://somewhere"),
        BlobConfigError::MemoryTakesNoPath
    ));
    assert!(matches!(
        refused("file://host/dir"),
        BlobConfigError::FilePathInvalid
    ));
    assert!(matches!(
        refused("not a url"),
        BlobConfigError::Url {
            field: "LIBERTY_BLOB_URL",
            ..
        }
    ));
    BlobConfig::from_url("s3://b?region=eu-west-1&virtual_hosted_style_request=true")
        .expect("valid");
}

#[tokio::test]
async fn a_missing_directory_is_a_configuration_error_at_connect() {
    let dir = tempfile::tempdir().expect("tempdir");
    let missing = dir.path().join("missing");
    let url = url::Url::from_directory_path(&missing).expect("absolute");
    let config = BlobConfig::from_url(url.as_str()).expect("valid");
    let error = config
        .connect(liberty_core::Limits::DEFAULT.assets.blob)
        .await
        .expect_err("missing directory");
    assert!(
        matches!(error, BlobConfigError::BucketMissing(_)),
        "{error:?}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_read_only_directory_is_refused_at_connect() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = tempfile::tempdir().expect("tempdir");
    let set = |mode| {
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(mode)).expect("chmod");
    };
    set(0o555);
    let url = url::Url::from_directory_path(dir.path()).expect("absolute");
    let outcome = BlobConfig::from_url(url.as_str())
        .expect("valid")
        .connect(liberty_core::Limits::DEFAULT.assets.blob)
        .await;
    set(0o755);
    let error = outcome.expect_err("a read-only directory");
    assert!(
        matches!(error, BlobConfigError::AccessDenied { .. }),
        "{error:?}"
    );
}
