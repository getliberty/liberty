//! [`TelemetryAllowlist`]: the rule over every product file, and its
//! messages.

use liberty_core::telemetry::{AttributeKey, FieldSite, SPAN_CONTROL_FIELDS};

use super::fields::{Field, Site, calls};
use super::instrument::{Instrumented, instruments};
use crate::tidy::model::Model;
use crate::tidy::rules::TidyRule;
use crate::tidy::{Finding, Rule};

/// `telemetry-allowlist`.
pub(crate) struct TelemetryAllowlist;

impl TidyRule for TelemetryAllowlist {
    fn id(&self) -> &'static str {
        "telemetry-allowlist"
    }

    fn description(&self) -> &'static str {
        "every tracing span field (`#[instrument]` fields included) and attribute-form event field in product code is an AttributeKey of the telemetry catalog"
    }

    fn check(&self, model: &Model) -> anyhow::Result<Vec<Finding>> {
        let mut findings = Vec::new();
        for file in model.product_files() {
            let error = |message: String, line: u32| {
                Finding::error(&file.path, Rule::TelemetryAllowlist, message).at_line(line)
            };
            for instrumented in instruments(file) {
                findings.extend(match instrumented {
                    Instrumented::NoSkipAll(line) => Some(error(NO_SKIP_ALL.to_owned(), line)),
                    Instrumented::Records(line, which) => Some(error(records(which), line)),
                    Instrumented::Field(field) => {
                        unlisted(Site::Span, &field).map(|message| error(message, field.line))
                    }
                });
            }
            for (site, field) in calls(file) {
                findings.extend(unlisted(site, &field).map(|message| error(message, field.line)));
            }
        }
        Ok(findings)
    }
}

const NO_SKIP_ALL: &str = "`#[instrument]` without `skip_all` records every argument as a span \
     field, unchecked against the telemetry catalog (`AttributeKey`, \
     liberty-core/src/telemetry/attribute.rs): add `skip_all` and list \
     allowlisted `fields(...)`, or create the span with `info_span!`";

/// The message for an `#[instrument(ret)]` or `#[instrument(err)]`.
fn records(which: &str) -> String {
    format!(
        "`#[instrument({which})]` records the return value or the error's text as a span \
         event field, unchecked against the telemetry catalog (an error text can quote \
         stored content): remove `{which}`, and record a closed outcome (`error.type`, \
         `liberty.outcome`) instead"
    )
}

/// The message for `field` at `site`, unless the catalog lists it.
fn unlisted(site: Site, field: &Field) -> Option<String> {
    if allowed(site, &field.name) {
        return None;
    }
    let (control, fate) = if site.is_span() {
        (
            format!(
                " or a span control field ({})",
                SPAN_CONTROL_FIELDS.join(", ")
            ),
            "every span field is exported as an attribute",
        )
    } else {
        (
            String::new(),
            "the log export drops an unlisted key, so this field never leaves the process; \
             write a local-only field as a bare name (`dataset = …`)",
        )
    };
    Some(format!(
        "`{}` is not a key of the telemetry catalog (`AttributeKey`, \
         liberty-core/src/telemetry/attribute.rs){control}: {fate}; use a listed key, list a \
         new one there if its values are bounded and content-free, or leave the value out \
         (never put document content, ids, tokens or personal data in telemetry)",
        field.name
    ))
}

/// Whether a `site` may name the field `name`.
fn allowed(site: Site, name: &str) -> bool {
    let site = if site.is_span() {
        FieldSite::Span
    } else {
        FieldSite::Event
    };
    AttributeKey::allows_field(name, site)
}

#[cfg(test)]
mod tests {
    use super::TelemetryAllowlist;
    use crate::tidy::rules::fixture::{findings, lines};

    const PRODUCT: &str = "crates/liberty-api/src/x.rs";

    #[test]
    fn catalog_keys_and_span_control_fields_pass() {
        let code = r#"
fn f(route: &str, gate: &str) {
    tracing::info_span!("request", otel.kind = "server", http.route = route, liberty.request.id = %id);
    tracing::span!(Level::DEBUG, "statement", db.query.summary = "SELECT");
    tracing::warn!(liberty.gate = gate, "refused: {gate}", gate = gate);
    tracing::warn!(target: "liberty_api", { "error.type" = "timeout" }, "slow");
    tracing::debug!(%liberty.outcome, "{}", value);
    info!("no fields, {x}", x = 1);
}
"#;
        assert_eq!(lines(&TelemetryAllowlist, PRODUCT, code), Vec::<u32>::new());
    }

    #[test]
    fn unlisted_fields_are_errors_naming_the_catalog() {
        let code = r#"
fn f() {
    tracing::info_span!("stage", document = %id);
    tracing::debug!(document.id = %id, "read");
    tracing::info_span!("stage", user.email = email);
    tracing::event!(Level::WARN, { "db.query.text" = sql }, "slow");
    tracing::info!(?url.query);
    tracing::info!(otel.name = "x", "control fields are for spans");
    warn!(target: "liberty", "r#type" = 1, "raw");
}
"#;
        let found = findings(&TelemetryAllowlist, &[(PRODUCT, code)]);
        let lines: Vec<u32> = found.iter().filter_map(|f| f.line).collect();
        assert_eq!(lines, [3, 4, 5, 6, 7, 8, 9]);
        let message = found[0].to_string();
        assert!(message.contains("`document`"), "{message}");
        assert!(message.contains("AttributeKey"), "{message}");
        assert!(
            message.contains("liberty-core/src/telemetry/attribute.rs"),
            "{message}"
        );
    }

    /// An event's bare Rust names are local line fields: the log export
    /// keeps listed keys only, and every key is namespaced (`a.b`).
    #[test]
    fn bare_event_fields_stay_local() {
        let code = "fn f() {\n    tracing::error!(%error, dataset = %ds, \"failed\");\n}\n";
        assert_eq!(lines(&TelemetryAllowlist, PRODUCT, code), Vec::<u32>::new());
        let dotted = "fn f() {\n    tracing::error!(exception.message = %e, \"failed\");\n}\n";
        let found = findings(&TelemetryAllowlist, &[(PRODUCT, dotted)]);
        assert_eq!(found.len(), 1);
        assert!(
            found[0].to_string().contains("log export drops"),
            "{}",
            found[0]
        );
    }

    #[test]
    fn instrument_must_skip_all() {
        let code = "#[instrument]\nfn a(token: &str) {}\n#[tracing::instrument(level = \"debug\")]\nfn b(id: &str) {}\n#[instrument(skip_all, fields(liberty.gate = %g))]\nfn c(g: &str) {}\nfn d() { x.instrument(span); }\n#[::tracing::instrument]\nfn e() {}\n#[cfg_attr(feature = \"x\", instrument(level = \"info\"))]\nfn f() {}\n#[cfg_attr(test, derive(Debug))]\nstruct G;\n";
        let found = findings(&TelemetryAllowlist, &[(PRODUCT, code)]);
        let lines: Vec<u32> = found.iter().filter_map(|f| f.line).collect();
        assert_eq!(lines, [1, 3, 8, 10]);
        assert!(found[0].to_string().contains("skip_all"), "{}", found[0]);
    }

    #[test]
    fn instrument_fields_are_judged_and_ret_err_refused() {
        let code = "#[instrument(skip_all, fields(document = %id, http.route = r, \"user.email\" = e))]\nfn a() {}\n#[tracing::instrument(skip_all, ret)]\nfn b() {}\n#[cfg_attr(x, tracing::instrument(skip_all, err(Display)))]\nfn c() {}\n";
        let found = findings(&TelemetryAllowlist, &[(PRODUCT, code)]);
        let messages: Vec<String> = found.iter().map(ToString::to_string).collect();
        assert_eq!(found.len(), 4, "{messages:?}");
        assert!(messages[0].contains("`document`"), "{messages:?}");
        assert!(messages[1].contains("`user.email`"), "{messages:?}");
        assert!(messages[2].contains("instrument(ret)"), "{messages:?}");
        assert!(messages[3].contains("instrument(err)"), "{messages:?}");
        let lines: Vec<u32> = found.iter().filter_map(|f| f.line).collect();
        assert_eq!(lines, [1, 1, 3, 5]);
    }

    #[test]
    fn macro_rules_bodies_count_and_others_do_not() {
        let rules = "macro_rules! m {\n    ($level:expr) => {\n        tracing::span!($level, \"request\", host = $h)\n    };\n}\n";
        assert_eq!(lines(&TelemetryAllowlist, PRODUCT, rules), [3]);
        let other =
            "fn f() {\n    log::info!(host.name = 1);\n    format!(\"{host}\", host = 1);\n}\n";
        assert_eq!(
            lines(&TelemetryAllowlist, PRODUCT, other),
            Vec::<u32>::new()
        );
        let test = "#[cfg(test)]\nmod tests {\n    fn t() { tracing::info!(host.name = 1); }\n}\n";
        assert_eq!(lines(&TelemetryAllowlist, PRODUCT, test), Vec::<u32>::new());
        let outside = "fn f() { tracing::info!(host.name = 1); }\n";
        for path in ["xtask/src/x.rs", "crates/liberty-api/tests/it/x.rs"] {
            assert_eq!(
                lines(&TelemetryAllowlist, path, outside),
                Vec::<u32>::new(),
                "{path}"
            );
        }
    }
}
