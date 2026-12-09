//! In-memory robot roles and multi-project cache invalidation.

use std::future::{Future, ready};
use std::sync::Mutex;
use std::time::Duration;

use liberty_auth::{
    AuthError, Authenticator, Credentials, Identity, Role, TokenAuthenticator, TokenSource, User,
    token_sha256,
};
use liberty_core::{AuthLimits, ProjectId, RobotId, Timestamp};
use liberty_store::StoreError;

#[derive(Debug, Default)]
struct MultiProjectTable {
    rows: Mutex<Vec<([u8; 32], liberty_store::StoredToken)>>,
}

impl MultiProjectTable {
    fn insert(&self, token: &str, project: &str, roles: &[&str]) {
        self.rows.lock().unwrap().push((
            token_sha256(token),
            liberty_store::StoredToken {
                id: "rob-multi".parse().unwrap(),
                project: project.parse().unwrap(),
                roles: roles.iter().map(|s| (*s).to_owned()).collect(),
                label: "multi".to_owned(),
                expires_at: None,
            },
        ));
    }

    fn clear(&self) {
        self.rows.lock().unwrap().clear();
    }
}

impl TokenSource for &'static MultiProjectTable {
    fn find(
        &self,
        digest: &[u8; 32],
        project: &ProjectId,
        _now: Timestamp,
    ) -> impl Future<Output = Result<Option<liberty_store::StoredToken>, StoreError>> + Send {
        let rows = self.rows.lock().unwrap();
        ready(Ok(rows
            .iter()
            .find(|(d, t)| d == digest && t.project == *project)
            .map(|(_, t)| t.clone())))
    }

    fn touch(&self, _ids: &[RobotId]) -> impl Future<Output = Result<(), StoreError>> + Send {
        ready(Ok(()))
    }
}

#[tokio::test]
async fn custom_and_multi_role_precedence_through_token_authenticator() {
    let table: &'static MultiProjectTable = Box::leak(Box::default());
    let cases = [
        (
            "tok-custom",
            "p1",
            vec!["custom-role"],
            Role::Viewer,
            "custom-role",
        ),
        (
            "tok-vc",
            "p1",
            vec!["viewer", "contributor"],
            Role::Viewer,
            "contributor",
        ),
        (
            "tok-cv",
            "p1",
            vec!["contributor", "viewer"],
            Role::Viewer,
            "contributor",
        ),
        (
            "tok-ed",
            "p1",
            vec!["editor", "developer"],
            Role::Editor,
            "developer",
        ),
        (
            "tok-de",
            "p1",
            vec!["developer", "editor"],
            Role::Editor,
            "developer",
        ),
        (
            "tok-ca",
            "p1",
            vec!["custom-role", "administrator"],
            Role::Administrator,
            "administrator",
        ),
    ];
    for (tok, proj, roles, _, _) in &cases {
        table.insert(tok, proj, roles);
    }
    let auth = TokenAuthenticator::new(table, &AuthLimits::DEFAULT);
    let p1: ProjectId = "p1".parse().unwrap();
    for (tok, _, _, expected_role, expected_name) in &cases {
        let id = auth
            .authenticate(Some(&p1), &Credentials::Bearer((*tok).to_owned()))
            .await
            .unwrap();
        assert_eq!(id.role, *expected_role, "{tok}");
        assert_eq!(id.role_name().unwrap().as_str(), *expected_name, "{tok}");
        if *expected_name == "developer" {
            for permission in [
                liberty_auth::ProjectPermission::ManageDatasets,
                liberty_auth::ProjectPermission::ManageGraphql,
            ] {
                assert_eq!(
                    liberty_auth::authorize_project(&id, permission),
                    Err(liberty_auth::AccessDenied::MissingInProject(permission)),
                );
            }
        }
    }
}

#[tokio::test]
async fn invalidate_evicts_cached_robot_across_multiple_projects() {
    let table: &'static MultiProjectTable = Box::leak(Box::default());
    let tok = "shared-org-robot-token-0123456789abcdefghijklmnopqrstuvwxyz01234";
    table.insert(tok, "p1", &["administrator"]);
    table.insert(tok, "p2", &["editor"]);

    let limits = AuthLimits {
        token_cache_ttl: Duration::from_mins(5),
        ..AuthLimits::DEFAULT
    };
    let auth = TokenAuthenticator::new(table, &limits);
    let p1: ProjectId = "p1".parse().unwrap();
    let p2: ProjectId = "p2".parse().unwrap();
    let bearer = Credentials::Bearer(tok.to_owned());

    assert_eq!(
        auth.authenticate(Some(&p1), &bearer).await.unwrap().role,
        Role::Administrator
    );
    assert_eq!(
        auth.authenticate(Some(&p2), &bearer).await.unwrap().role,
        Role::Editor
    );

    table.clear();
    // Both projects still cached before invalidation.
    assert!(auth.authenticate(Some(&p1), &bearer).await.is_ok());
    assert!(auth.authenticate(Some(&p2), &bearer).await.is_ok());

    // Single invalidation evicts every cached project entry for this digest.
    auth.invalidate(&token_sha256(tok));
    assert!(matches!(
        auth.authenticate(Some(&p1), &bearer).await,
        Err(AuthError::SessionNotFound)
    ));
    assert!(matches!(
        auth.authenticate(Some(&p2), &bearer).await,
        Err(AuthError::SessionNotFound)
    ));
}

/// A robot token's identity names its robot and caps its roles at the
/// robot ceiling (developer → editor); a person's identity names no robot
/// and keeps its roles. The management adapter maps both by these.
#[tokio::test]
async fn a_robot_identity_names_its_robot_and_caps_its_roles() {
    let table: &'static MultiProjectTable = Box::leak(Box::default());
    table.insert("tok-dev", "p1", &["developer", "custom-role"]);
    let auth = TokenAuthenticator::new(table, &AuthLimits::DEFAULT);
    let p1: ProjectId = "p1".parse().unwrap();
    let robot = auth
        .authenticate(Some(&p1), &Credentials::Bearer("tok-dev".to_owned()))
        .await
        .unwrap();
    assert!(robot.is_robot());
    assert_eq!(robot.robot_id().map(RobotId::as_str), Some("rob-multi"));
    let capped: Vec<&str> = robot.project_role_names().collect();
    assert_eq!(capped, ["editor", "custom-role"]);

    let person = Identity {
        user: Some(User::session(
            "u-person".parse().unwrap(),
            "Person",
            "person@example.test",
        )),
        ..robot.clone()
    };
    assert!(!person.is_robot());
    assert_eq!(person.robot_id(), None);
    let kept: Vec<&str> = person.project_role_names().collect();
    assert_eq!(kept, ["developer", "custom-role"]);
    assert!(!Identity::anonymous().is_robot());
}
