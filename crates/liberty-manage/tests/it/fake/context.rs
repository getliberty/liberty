//! Call contexts and memberships for the tests.

use std::net::IpAddr;

use liberty_manage::{
    Action, Authenticated, CallContext, Channel, ClientKey, FrontEnd, LocalCli, Memberships,
    OrganizationMembership, OrganizationRole, Principal, ProjectMembership, ProjectRole, RequestId,
    Resource, ResourcePermission,
};

/// The grant `cors.add` requires.
pub(crate) const CORS_CREATE: ResourcePermission = ResourcePermission {
    resource: Resource::ProjectCors,
    action: Action::Create,
};

/// A call of `principal` over HTTP from the local machine.
pub(crate) fn http(principal: &Principal) -> CallContext {
    http_from(principal, None)
}

/// A call of `principal` over HTTP from `peer` (`None`: the local machine).
pub(crate) fn http_from(principal: &Principal, peer: Option<IpAddr>) -> CallContext {
    let client = peer.map_or(ClientKey::LOCAL, ClientKey::peer);
    let caller = Authenticated::for_tests(principal.clone());
    CallContext::http(caller, RequestId::new(), client)
}

/// A call of `principal` over MCP on stdio.
pub(crate) fn mcp(principal: &Principal) -> CallContext {
    let caller = Authenticated::for_tests(principal.clone());
    CallContext::mcp(caller, RequestId::new(), ClientKey::LOCAL)
}

/// A call of `principal` over the Console.
pub(crate) fn console(principal: &Principal) -> CallContext {
    let caller = Authenticated::for_tests(principal.clone());
    CallContext::console(caller, RequestId::new(), ClientKey::LOCAL)
}

/// A call of the local operator `ops` on the `liberty` CLI.
pub(crate) fn operator() -> CallContext {
    CallContext::local_cli(LocalCli::claim(), "ops".to_owned())
}

pub(crate) const MCP: Channel = Channel::Generated(FrontEnd::Mcp);

/// `roles` on project `project`.
pub(crate) fn project_member(project: &str, roles: &[ProjectRole]) -> Memberships {
    Memberships {
        projects: vec![ProjectMembership {
            project: project.parse().unwrap(),
            roles: roles.to_vec(),
        }],
        ..Memberships::default()
    }
}

/// An administrator of organization `organization`.
pub(crate) fn organization_admin(organization: &str) -> Memberships {
    Memberships {
        organizations: vec![OrganizationMembership {
            organization: organization.parse().unwrap(),
            roles: vec![OrganizationRole::Administrator],
        }],
        ..Memberships::default()
    }
}
