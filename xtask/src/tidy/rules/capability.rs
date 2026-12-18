//! `capability`: a capability of one crate may be named only where it is
//! held. Today: `liberty-store`'s `ScopeIssuer`, which resolves a
//! principal's tenant scope, is named only in the store itself,
//! `liberty-manage` (the one caller of `resolve_scope`) and
//! `liberty-server` (which hands it from the store to manage); and
//! `liberty-auth`'s `Identity::is_authenticated`, which says only that a
//! request carries credentials, not that its caller is a member, is named
//! only in `liberty-auth`. Elsewhere ask `holds_role` or `authorize_member`.
//! Judged on identifier tokens, so prose and string
//! literals do not count.

use crate::tidy::model::{Model, TokKind};
use crate::tidy::rules::TidyRule;
use crate::tidy::{Finding, Rule};

/// A capability and the crate directories that may name it.
struct Capability {
    /// Its identifiers (the type, and the method that mints it).
    names: &'static [&'static str],
    /// The crate directories (`crates/<name>/`) allowed to name it.
    holders: &'static [&'static str],
    /// Why, for the message.
    why: &'static str,
}

const CAPABILITIES: &[Capability] = &[
    Capability {
        names: &["ScopeIssuer", "scope_issuer"],
        holders: &[
            "crates/liberty-store/",
            "crates/liberty-manage/",
            "crates/liberty-server/",
        ],
        why: "it resolves tenant scopes; only liberty-manage may (decision 2026-12-04-mgmt-tenant-scope)",
    },
    Capability {
        names: &["is_authenticated"],
        holders: &["crates/liberty-auth/"],
        why: "a stranger holding no role is signed in too; ask `holds_role` or `liberty_auth::authorize_member` (decision 2026-12-18-session-admission-fix)",
    },
];

/// `capability`.
pub(crate) struct CapabilityHolders;

impl TidyRule for CapabilityHolders {
    fn id(&self) -> &'static str {
        "capability"
    }

    fn description(&self) -> &'static str {
        "a capability is named only where it is held (ScopeIssuer: store, manage, server; is_authenticated: auth)"
    }

    fn check(&self, model: &Model) -> anyhow::Result<Vec<Finding>> {
        let mut findings = Vec::new();
        for file in &model.rust {
            for capability in CAPABILITIES {
                if capability
                    .holders
                    .iter()
                    .any(|holder| file.path.as_str().starts_with(holder))
                {
                    continue;
                }
                for tok in &file.tokens.toks {
                    let name = &file.text[tok.start..tok.end];
                    if tok.kind == TokKind::Ident && capability.names.contains(&name) {
                        findings.push(
                            Finding::error(
                                &file.path,
                                Rule::Capability,
                                format!(
                                    "`{name}` is named outside its holders ({}): {}",
                                    capability.holders.join(", "),
                                    capability.why
                                ),
                            )
                            .at_line(tok.line),
                        );
                    }
                }
            }
        }
        Ok(findings)
    }
}

#[cfg(test)]
mod tests {
    use super::CapabilityHolders;
    use crate::tidy::rules::fixture::lines;

    #[test]
    fn scope_issuer_is_named_only_by_its_holders() {
        let code = "fn f(issuer: &ScopeIssuer) {}\nfn g() { store.manage().scope_issuer(); }\n";
        assert_eq!(
            lines(&CapabilityHolders, "crates/liberty-api/src/x.rs", code),
            [1, 2]
        );
        for holder in ["liberty-store", "liberty-manage", "liberty-server"] {
            let path = format!("crates/{holder}/src/x.rs");
            assert_eq!(
                lines(&CapabilityHolders, &path, code),
                Vec::<u32>::new(),
                "{holder}"
            );
        }
        let prose = "/// Not a `ScopeIssuer` user.\nconst S: &str = \"ScopeIssuer\";\n";
        assert_eq!(
            lines(&CapabilityHolders, "crates/liberty-api/src/x.rs", prose),
            Vec::<u32>::new()
        );
    }

    #[test]
    fn membership_is_asked_of_the_auth_crate_outside_its_holders() {
        let code = "fn f(identity: &Identity) -> bool {\n    identity.is_authenticated()\n}\n";
        assert_eq!(
            lines(&CapabilityHolders, "crates/liberty-assets/src/x.rs", code),
            [2]
        );
        for holder in [
            "crates/liberty-auth/src/access.rs",
            "crates/liberty-auth/tests/it/x.rs",
        ] {
            assert_eq!(
                lines(&CapabilityHolders, holder, code),
                Vec::<u32>::new(),
                "{holder}"
            );
        }
        let rules = "crates/liberty-api/src/framework/auth_rules.rs";
        assert_eq!(lines(&CapabilityHolders, rules, code), [2]);
    }
}
