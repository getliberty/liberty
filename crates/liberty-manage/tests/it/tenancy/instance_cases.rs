//! Tenancy cases for instance-scoped administration commands (no tenant id).

use super::cases::{Case, instance};

pub(super) fn cases() -> Vec<Case> {
    vec![
        instance("permission.list"),
        instance("permission.check"),
        instance("principal.me"),
        instance("org.list"),
        instance("org.create"),
        instance("project.list"),
        instance("project.choices"),
        instance("token.rotate"),
        instance("invite.accept"),
        // The requester is the authority, outside any tenant scope.
        instance("access_request.create"),
        instance("access_request.mine"),
        instance("access_request.state"),
        instance("hook.allow_network"),
        instance("hook.remove_network"),
        instance("hook.list_networks"),
        instance("audit.list"),
        instance("instance.metrics"),
        instance("instance.metrics_history"),
        instance("audit.prune"),
        instance("key.list"),
        instance("key.init"),
        instance("key.rotate"),
        instance("key.rewrap"),
        instance("key.retire"),
        instance("user.list"),
        instance("user.invite_admin"),
        instance("user.cancel_admin_invite"),
        instance("user.rename"),
        instance("user.grant_admin"),
        instance("user.revoke_admin"),
        instance("user.revoke_sessions"),
        instance("admin.bootstrap"),
    ]
}
