//! A hook's settings: what building them refuses, the method set the
//! store allows, and secrets and credentials that never print.

use liberty_manage::webhook::{
    ConfigError, HeaderError, HttpMethod, SecretError, TargetUrlError, WebhookConfig,
};
use liberty_wire::manage::hooks::HookSettings;
use serde_json::{Value as Json, json};

use super::{base, config, try_config};

#[test]
fn secret_and_header_values_never_in_debug() {
    let hook = config(
        json!({"dataset": "*", "url": "https://user:hunter4@a.example/in?token=hunter5",
        "apiVersion": "v1", "rule": {"on": ["create"]}, "secret": "hunter2-secret",
        "headers": {"Authorization": "Bearer hunter3-token"}}),
    );
    let debug = format!("{hook:?} {:?}", hook.signer());
    for secret in ["hunter2", "hunter3", "hunter4", "hunter5", "user"] {
        assert!(!debug.contains(secret), "{secret} in {debug}");
    }
    assert!(debug.contains("authorization") && debug.contains("https://a.example/in"));
    let error = try_config(patched(json!({"url": "ftp://user:hunter6@a.example"})));
    assert!(error.is_err_and(|e| !format!("{e} {e:?}").contains("hunter6")));
}

fn patched(patch: Json) -> Json {
    let mut body = base(json!({"on": ["create"]}));
    if let (Json::Object(body), Json::Object(patch)) = (&mut body, patch) {
        body.extend(patch);
    }
    body
}

fn refused(patch: Json) -> ConfigError {
    match try_config(patched(patch)) {
        Err(error) => error,
        Ok(hook) => panic!("accepted: {hook:?}"),
    }
}

fn headers(entries: &[(&str, &str)]) -> Json {
    Json::Object(
        entries
            .iter()
            .map(|(n, v)| ((*n).to_owned(), json!(v)))
            .collect(),
    )
}

#[test]
fn config_refuses_bad_values() {
    use ConfigError as E;
    assert!(matches!(
        refused(json!({"url": "ftp://a.example/x"})),
        E::Url(TargetUrlError::NotHttp)
    ));
    assert!(matches!(
        refused(json!({"url": "not a url"})),
        E::Url(TargetUrlError::Parse(_))
    ));
    let long = format!("https://a.example/{}", "a".repeat(2048));
    assert!(matches!(
        refused(json!({"url": long})),
        E::Url(TargetUrlError::TooLong(_))
    ));
    assert!(matches!(refused(json!({"httpMethod": "OPTIONS"})), E::Method(m) if m == "OPTIONS"));
    assert!(
        matches!(refused(json!({"rule": {"on": ["created"]}})), E::Operation(o) if o == "created")
    );
    assert!(matches!(
        refused(json!({"rule": {"on": []}})),
        E::NoOperations
    ));
    assert!(matches!(
        refused(json!({"secret": ""})),
        E::Secret(SecretError::Empty)
    ));
    let header = |entries: &[(&str, &str)]| match refused(json!({"headers": headers(entries)})) {
        E::Headers(error) => error,
        other => panic!("{other:?}"),
    };
    assert!(matches!(
        header(&[("bad name", "x")]),
        HeaderError::Name { .. }
    ));
    assert!(matches!(header(&[("x_y", "x")]), HeaderError::NameCharacters(n) if n == "x_y"));
    assert!(matches!(
        header(&[("X-A", "a\nb")]),
        HeaderError::Value { .. }
    ));
    assert!(
        matches!(header(&[("X-A", "1"), ("x-a", "2")]), HeaderError::Duplicate(n) if n == "x-a")
    );
    let big = "a".repeat(2048);
    assert!(matches!(
        header(&[("x", &big)]),
        HeaderError::TooLarge(2049)
    ));
}

#[test]
fn reserved_header_names_are_refused() {
    let reserved = [
        "Host",
        "Content-Length",
        "transfer-encoding",
        "Connection",
        "TE",
        "Upgrade",
        "Trailer",
        "Expect",
        "Keep-Alive",
        "Proxy-Authorization",
        "proxy-connection",
    ];
    for name in reserved {
        let error = refused(json!({"headers": headers(&[(name, "x")])}));
        assert!(
            matches!(&error, ConfigError::Headers(HeaderError::Reserved(n)) if n == name),
            "{name}: {error:?}"
        );
    }
}

#[test]
fn settings_at_the_limits_are_accepted() {
    // 2048 bytes of names and values; unknown fields (the create body's
    // `name`, a future field) are ignored.
    let exact = "a".repeat(2047);
    let hook = try_config(patched(json!({"headers": headers(&[("x", &exact)]),
        "name": "n", "futureField": 1, "secret": "s"})));
    assert!(hook.is_ok(), "{hook:?}");
    let url = format!("https://a.example/{}", "a".repeat(2048 - 18));
    assert!(try_config(patched(json!({"url": url}))).is_ok());
}

#[test]
fn shape_errors_are_the_wire_parsers() {
    for patch in [
        json!({"apiVersion": "2021-03-25"}),
        json!({"dataset": "**"}),
    ] {
        assert!(serde_json::from_value::<HookSettings>(patched(patch)).is_err());
    }
}

#[test]
fn http_methods_match_the_store_check() {
    let schema = include_str!("../../../../liberty-store/schema/current.sql");
    let methods: Vec<String> = HttpMethod::ALL
        .iter()
        .map(|m| format!("'{}'::text", m.as_str()))
        .collect();
    let check = format!(
        "CHECK ((http_method = ANY (ARRAY[{}])))",
        methods.join(", ")
    );
    assert!(
        schema.contains(&check),
        "the store's CHECK differs from {check}"
    );
    let hook: WebhookConfig = config(base(json!({"on": ["create"]})));
    assert_eq!(hook.http_method, HttpMethod::Post);
    assert_eq!(
        config(patched(json!({"httpMethod": "PATCH"}))).http_method,
        HttpMethod::Patch
    );
}
