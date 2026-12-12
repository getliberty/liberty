//! [`decide`]: the one CORS verdict for a request's `Origin`, shared by the
//! CORS layer and `/check/cors`. A project host allows an origin the
//! operator lists for it (with credentials) or one of the project's stored
//! origins (with credentials only when stored so); the global and CDN
//! hosts allow none; the dev switch mirrors every origin with credentials.

use http::HeaderValue;
use liberty_manage::cors::CorsDecision;

use super::{CorsPolicy, ProjectOrigins};
use crate::host::HostTarget;

/// The verdict for `origin` on the host `target` addresses. Reads the
/// database only on a project's first request on this node (`origins`).
pub(crate) async fn decide(
    policy: &CorsPolicy,
    origins: &ProjectOrigins,
    origin: &HeaderValue,
    target: Option<&HostTarget>,
) -> CorsDecision {
    match (policy, target) {
        (CorsPolicy::DevPermissive, _) => CorsDecision::Allow { credentials: true },
        (CorsPolicy::Allowlist(_), Some(HostTarget::Project(project))) => {
            let listed = origin
                .to_str()
                .is_ok_and(|text| policy.lists(text, project));
            if listed {
                CorsDecision::Allow { credentials: true }
            } else {
                origins.decide(project, origin).await
            }
        }
        (CorsPolicy::Allowlist(_), Some(HostTarget::Global | HostTarget::Cdn) | None) => {
            CorsDecision::Deny
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use liberty_core::ProjectId;

    use super::*;
    use crate::middleware::cors::origins::tests::{FakeSource, stored};

    fn project(id: &str) -> ProjectId {
        id.parse().unwrap()
    }

    fn operator() -> CorsPolicy {
        CorsPolicy::Allowlist(BTreeMap::from([(
            project("p1"),
            BTreeSet::from(["http://localhost:3333"
                .parse::<liberty_core::Origin>()
                .unwrap()]),
        )]))
    }

    async fn verdict(policy: &CorsPolicy, origin: &'static str, host: &HostTarget) -> CorsDecision {
        let source = FakeSource::new([(
            "p1",
            vec![
                stored(1, "https://site.example", false),
                stored(2, "https://studio.example", true),
            ],
        )]);
        let origins = ProjectOrigins::new(source);
        decide(
            policy,
            &origins,
            &HeaderValue::from_static(origin),
            Some(host),
        )
        .await
    }

    #[tokio::test]
    async fn the_operator_list_and_the_stored_origins_add_up_per_project() {
        let p1 = HostTarget::Project(project("p1"));
        let p2 = HostTarget::Project(project("p2"));
        let allow = |credentials| CorsDecision::Allow { credentials };
        let cases = [
            (operator(), "http://localhost:3333", &p1, allow(true)),
            (operator(), "https://studio.example", &p1, allow(true)),
            (operator(), "https://site.example", &p1, allow(false)),
            (operator(), "https://evil.example", &p1, CorsDecision::Deny),
            (operator(), "http://localhost:3333", &p2, CorsDecision::Deny),
            (
                CorsPolicy::default(),
                "http://localhost:3333",
                &p1,
                CorsDecision::Deny,
            ),
            (
                CorsPolicy::default(),
                "https://studio.example",
                &p1,
                allow(true),
            ),
        ];
        for (policy, origin, host, expected) in cases {
            assert_eq!(
                verdict(&policy, origin, host).await,
                expected,
                "{origin} {host:?}"
            );
        }
    }

    #[tokio::test]
    async fn the_global_host_never_allows_and_the_dev_switch_always_does() {
        for host in [HostTarget::Global, HostTarget::Cdn] {
            for origin in ["http://localhost:3333", "https://studio.example"] {
                assert_eq!(
                    verdict(&operator(), origin, &host).await,
                    CorsDecision::Deny
                );
            }
        }
        let any = verdict(
            &CorsPolicy::DevPermissive,
            "http://any.test",
            &HostTarget::Global,
        )
        .await;
        assert_eq!(any, CorsDecision::Allow { credentials: true });
    }
}
